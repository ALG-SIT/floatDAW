//! v3 §5 Phase 0 Track(ClipPlayer→Gain/Pan→Mute/Solo)→Master graph compiler.

#[cfg(test)]
pub(crate) static QUIESCENCE_FIXTURE_COMPILATION: std::sync::Mutex<()> = std::sync::Mutex::new(());

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool, AtomicI64, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::{Arc, Mutex};

/// Fixed-size checked render failure; chain admission never blames a member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphRenderFailure {
    /// An identified processor failed on this call.
    Processor(InstanceId),
    /// An offline stage withheld wet audio because its latency no longer matched.
    LatencyChanged(InstanceId),
    /// A retained chain failed without an identifiable member.
    HostedChain {
        /// Track owning the retained chain.
        track: TrackId,
        /// Exact adapter failure from this call.
        failure: float_clap_host_adapter::RetainedChainFailure,
    },
}

use float_clap_host_adapter::{
    RetainedChainFailure, RetainedClapChain, RetainedClapSpec, RetainedMidiEvent,
    RetainedMidiMessage, RetainedNoteEvent, RetainedParameterEvent,
};
use float_core::{
    AutomationLaneState, AutomationTarget, BeatTick, ClipContent, ClipExtent, ClipPlacement,
    CurveShape, DurationValue, Fade, FadeCurve, InstanceId, MediaId, MeterMap, MidiEventKind,
    PluginBusPort, Project, SampleTime, StretchMode, TICKS_PER_QUARTER, TempoMap, TimeSignature,
    TrackId, TrackKind,
};
use float_media::{MediaBuffer, MediaCursor};
use float_plugin::RtPluginProcessor;
use float_plugin_sandbox::{
    PluginHealth, SandboxBusRole, SandboxGainChain, SandboxParameterEvent, SandboxTransportInfo,
    TRANSPORT_FLAG_CYCLING, TRANSPORT_FLAG_PLAYING, TRANSPORT_FLAG_RECORDING, TRANSPORT_FLAG_VALID,
};
use thiserror::Error;

use crate::{AutomationWrite, BlockEvent, RtEvent, RtTrackParameter};
use crate::{
    GainReductionSnapshot, InstanceMeterSnapshot, MasterMeterSnapshot, MasterSpectrumSnapshot,
};

const MAX_HOSTED_BLOCK_FRAMES: usize = 4_096;
const MAX_GRAPH_TRACK_SCRATCH_BYTES: usize = 256 * 1024 * 1024;
const MAX_PLUGIN_BUS_BUFFER_FRAMES: usize = 4_096;
const MAX_HOSTED_EVENTS: usize = 4_096;
const MAX_CONCURRENT_PLUGIN_STARTS: usize = 4;
const MIDI_SYNTH_GAIN: f32 = 0.12;
const MIX_RAMP_MILLISECONDS: u32 = 15;
const EFFECT_RAMP_MILLISECONDS: u32 = 30;
const TIMELINE_MIDI_NOTE_STATES: usize = 16 * 128;
const STOP_RELEASE_EVENT_BUDGET: usize = 1_024;
/// Deterministic multi-bus sandbox tenant used by routing regression tests.
const MULTIBUS_TEST_PLUGIN_ID: &str = "dev.floatdaw.sandbox-multibus-test";
const CONTEXT_GAIN_TEST_PLUGIN_ID: &str = "dev.floatdaw.sandbox-context-gain-test";
const RESET_TEST_PLUGIN_ID: &str = "dev.floatdaw.sandbox-reset-test";

pub(crate) fn clap_edit_error() -> GraphCompileError {
    GraphCompileError::UnsupportedProfile {
        feature: "external CLAP parameter",
        reason: "expected a writable decimal ID and Plain value in the current child domain; retry after restart",
    }
}
pub(crate) fn external_clap_parameter_id(parameter: &str) -> Option<u32> {
    if !parameter.bytes().all(|b| b.is_ascii_digit())
        || (parameter.len() > 1 && parameter.starts_with('0'))
    {
        return None;
    }
    parameter.parse().ok().filter(|id| *id != u32::MAX)
}

// The staged producer and the direct setter accept the same legacy IDs.
pub(crate) fn sandbox_parameter_id(parameter: &str) -> Option<u32> {
    if parameter == "gain" {
        Some(0)
    } else {
        parameter
            .strip_prefix("vst3:")
            .or_else(|| parameter.strip_prefix("au:"))
            .unwrap_or(parameter)
            .parse()
            .ok()
    }
}

#[cfg(test)]
mod sandbox_parameter_id_tests {
    #[test]
    fn preserves_legacy_gain_and_native_id_contract() {
        for (parameter, expected) in [
            ("gain", Some(0)),
            ("0", Some(0)),
            ("vst3:0", Some(0)),
            ("au:0", Some(0)),
            ("42", Some(42)),
            ("vst3:42", Some(42)),
            ("au:42", Some(42)),
            ("invalid", None),
            ("vst3:", None),
            ("au:-1", None),
            ("4294967296", None),
        ] {
            assert_eq!(
                super::sandbox_parameter_id(parameter),
                expected,
                "{parameter}"
            );
        }
    }
}

#[cfg(debug_assertions)]
mod foreign_stage_trace {
    use super::InstanceId;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

    const CAPACITY: usize = 4096;
    struct Entry {
        ready: AtomicBool,
        id_low: AtomicU64,
        id_high: AtomicU64,
        timeline: AtomicU64,
        frames: AtomicUsize,
    }
    impl Entry {
        const fn new() -> Self {
            Self {
                ready: AtomicBool::new(false),
                id_low: AtomicU64::new(0),
                id_high: AtomicU64::new(0),
                timeline: AtomicU64::new(0),
                frames: AtomicUsize::new(0),
            }
        }
    }
    static TRACE: [Entry; CAPACITY] = [const { Entry::new() }; CAPACITY];
    static NEXT: AtomicUsize = AtomicUsize::new(0);

    pub(super) fn record(instance: InstanceId, timeline_start: u64, frames: usize) {
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let entry = &TRACE[sequence % CAPACITY];
        entry.ready.store(false, Ordering::Relaxed);
        let id = instance.as_uuid().as_u128();
        entry.id_low.store(id as u64, Ordering::Relaxed);
        entry.id_high.store((id >> 64) as u64, Ordering::Relaxed);
        entry.timeline.store(timeline_start, Ordering::Relaxed);
        entry.frames.store(frames, Ordering::Relaxed);
        entry.ready.store(true, Ordering::Release);
    }

    pub(super) fn take() -> Vec<(InstanceId, u64, usize)> {
        let count = NEXT.swap(0, Ordering::AcqRel).min(CAPACITY);
        let start = NEXT.load(Ordering::Acquire);
        (0..count)
            .filter_map(|offset| {
                let entry = &TRACE[(start + offset) % CAPACITY];
                if !entry.ready.swap(false, Ordering::AcqRel) {
                    return None;
                }
                let id = u128::from(entry.id_low.load(Ordering::Relaxed))
                    | (u128::from(entry.id_high.load(Ordering::Relaxed)) << 64);
                Some((
                    InstanceId::from_uuid(uuid::Uuid::from_u128(id)),
                    entry.timeline.load(Ordering::Relaxed),
                    entry.frames.load(Ordering::Relaxed),
                ))
            })
            .collect()
    }
}

#[cfg(test)]
mod audio_v2_render_audit_regression {
    use super::*;
    use float_core::{
        AudioClipContent, Clip, ClipContent, ClipFades, ClipId, ClipPlacement, Db, MediaAsset,
        MediaStorageMode, MixerState, ProjectId, ProjectMeta, SampleTime, TimeSignature, Track,
        TrackMixState,
    };

    fn graph_with_samples(samples: Vec<f32>, gain_db: f64, tracks: usize) -> CompiledGraph {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa7d1));
        let extent = ClipExtent::samples(samples.len() as i64).unwrap();
        let tracks = (0..tracks)
            .map(|index| {
                let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa7d2 + index as u128));
                let clip = Clip::new(
                    ClipId::from_uuid(uuid::Uuid::from_u128(0xa7d3 + index as u128)),
                    ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    extent,
                    ClipContent::Audio(
                        AudioClipContent::new(
                            media_id,
                            SampleTime::ZERO,
                            samples.len() as i64,
                            StretchMode::None,
                        )
                        .unwrap(),
                    ),
                    ClipFades::default(),
                    Db::UNITY,
                )
                .unwrap();
                Track::with_clips(
                    track_id,
                    TrackKind::Audio,
                    format!("Audio {index}"),
                    vec![clip],
                    TrackMixState {
                        volume: Db::new(gain_db).unwrap(),
                        ..TrackMixState::default()
                    },
                )
            })
            .collect();
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa7d4)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            tracks,
            MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/render-audit.wav",
                "render-audit",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(Arc::<[f32]>::from(samples), 1, sample_rate).unwrap(),
        )]);
        GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap()
    }

    #[test]
    fn finite_gain_overflow_is_counted_before_track_sanitization() {
        let graph = graph_with_samples(vec![f32::MAX; 8], 6.0, 1);
        let before = graph
            .render_audit()
            .nonfinite_samples_before_sanitization
            .unwrap();
        let mut output = vec![0.0; 16];
        graph.render_offline_block_checked(0, &mut output).unwrap();
        assert!(
            output
                .iter()
                .all(|sample| sample.is_finite() && *sample == 0.0)
        );
        assert_eq!(
            graph.render_audit().nonfinite_samples_before_sanitization,
            Some(before + 16)
        );
    }

    #[test]
    fn final_master_sum_overflow_is_counted_before_sanitization() {
        let graph = graph_with_samples(vec![f32::MAX; 8], 0.0, 2);
        let before = graph
            .render_audit()
            .nonfinite_samples_before_sanitization
            .unwrap();
        let mut output = vec![0.0; 16];
        graph.render_offline_block_checked(0, &mut output).unwrap();
        assert!(
            output
                .iter()
                .all(|sample| sample.is_finite() && *sample == 0.0)
        );
        assert_eq!(
            graph.render_audit().nonfinite_samples_before_sanitization,
            Some(before + 16)
        );
    }
}

/// Returns test instrumentation for actual engine-to-sandbox stage executions.
/// The trace is available only in debug builds and is absent from release builds.
#[cfg(debug_assertions)]
#[doc(hidden)]
pub fn take_foreign_stage_execution_trace() -> Vec<(InstanceId, u64, usize)> {
    foreign_stage_trace::take()
}

/// Live plug-in state captured successfully, with instances whose state was unavailable.
pub(crate) struct ExternalPluginStateCapture {
    pub(crate) states: Vec<(InstanceId, Vec<u8>)>,
    pub(crate) failed_instances: Vec<InstanceId>,
    pub(crate) sandbox_boundaries: Vec<CapturedSandboxBoundary>,
    pub(crate) no_clap_state: Vec<InstanceId>,
}

#[cfg(test)]
thread_local! { static GROUP_LOOKUP_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
#[cfg(test)]
fn count_group_lookup_visit() {
    GROUP_LOOKUP_VISITS.with(|v| v.set(v.get() + 1));
}

fn group_destination(project: &Project, id: TrackId) -> Option<TrackId> {
    project
        .track_groups()
        .iter()
        .find(|group| {
            group.members.iter().any(|member| {
                #[cfg(test)]
                count_group_lookup_visit();
                *member == id
            })
        })
        .map(|group| group.bus)
}

/// Solo判定の全体像。コンパイル、再生中の更新、書き出しの到達判定が同じ規則を使う。
///
/// 優先順位（高い順）:
/// 1. マスターのMuteはすべてを無音にする。
/// 2. 明示Muteは、そのトラック自身のフェーダー後の信号（直接出力・ポストセンド・
///    ポスト取り出しの経路）を常に止める。Soloが付いていても同じ。プリフェーダーの取り出しだけは従来どおり残る。
/// 3. Soloの対象は、Audio/MIDI、グループバス、**グループに属さないリターンバス**。
///    複数のSoloは和集合で、どれかに入っていれば鳴る。
/// 4. 直接Solo（Audio/MIDI/グループバス）だけがあるときは従来どおり。Soloでない送り元は
///    直接出力もポストセンドも止まり、グループに属さないバスは常に鳴る。
/// 5. リターンバスのSoloがあるときは、マスターへの直接出力を「Soloしたバス」「Soloしたトラック」
///    「Soloしたグループとそのメンバー」に限る。送り元の処理とPre/Postセンドは止めないので、
///    Soloしたバスにはセンド成分がそのまま届く。
#[derive(Debug, Default)]
pub(crate) struct SoloPlan {
    group_of: HashMap<TrackId, TrackId>,
    group_buses: std::collections::HashSet<TrackId>,
    soloed_group_buses: std::collections::HashSet<TrackId>,
    buses_with_soloed_member: std::collections::HashSet<TrackId>,
    any_direct_solo: bool,
    any_return_solo: bool,
}

impl SoloPlan {
    /// プロジェクト全体から一度だけ構築する。トラック数とグループ数に線形。
    pub(crate) fn new(project: &Project) -> Self {
        let mut plan = Self::default();
        for group in project.track_groups() {
            #[cfg(test)]
            count_group_lookup_visit();
            plan.group_buses.insert(group.bus);
            for member in &group.members {
                #[cfg(test)]
                count_group_lookup_visit();
                plan.group_of.entry(*member).or_insert(group.bus);
            }
        }
        for track in project.tracks() {
            #[cfg(test)]
            count_group_lookup_visit();
            if !track.solo() {
                continue;
            }
            let id = track.id();
            if plan.group_buses.contains(&id) {
                plan.soloed_group_buses.insert(id);
                plan.any_direct_solo = true;
            } else if matches!(track.kind(), TrackKind::Audio | TrackKind::Midi) {
                if let Some(bus) = plan.group_of.get(&id) {
                    plan.buses_with_soloed_member.insert(*bus);
                }
                plan.any_direct_solo = true;
            } else if track.kind() == TrackKind::Bus {
                plan.any_return_solo = true;
            }
        }
        plan
    }

    /// グループの出力バス。最初に見つかった所属を採用する。
    pub(crate) fn group_bus_of(&self, track: TrackId) -> Option<TrackId> {
        self.group_of.get(&track).copied()
    }

    /// マスターまたはグループバスへの直接出力がSoloを通るか。Muteは含まない。
    pub(crate) fn output_audible(&self, track: &float_core::Track) -> bool {
        let id = track.id();
        match track.kind() {
            TrackKind::Audio | TrackKind::Midi => {
                !(self.any_direct_solo || self.any_return_solo)
                    || track.solo()
                    || self
                        .group_of
                        .get(&id)
                        .is_some_and(|bus| self.soloed_group_buses.contains(bus))
            }
            TrackKind::Bus => {
                !self.any_return_solo || track.solo() || self.buses_with_soloed_member.contains(&id)
            }
            TrackKind::Master => true,
        }
    }

    /// フェーダー後のセンドと取り出し経路がSoloを通るか。Muteは含まない。
    ///
    /// リターンSoloの間は、送り元が直接出力を止められていてもセンドは生かす。
    pub(crate) fn send_audible(&self, track: &float_core::Track) -> bool {
        match track.kind() {
            TrackKind::Audio | TrackKind::Midi => {
                self.any_return_solo || self.output_audible(track)
            }
            TrackKind::Bus | TrackKind::Master => true,
        }
    }
}

/// Whether an enabled send taps this track before its fader and mute, or
/// routes a plug-in output bus elsewhere. Such a route keeps reaching its
/// destination when the track is muted or silenced by another track's solo.
pub fn track_has_pre_fader_route(project: &Project, track: TrackId) -> bool {
    project.mixer().sends().iter().any(|send| {
        send.source == track && send.enabled && (send.pre_fader || send.source_output.is_some())
    })
}

/// Whether a track's processing reaches the master mix through its direct
/// output or an enabled send, following the graph's mute and solo rules.
pub fn track_reaches_output(project: &Project, track: &float_core::Track) -> bool {
    track_reaches_output_target(project, track, None)
}

/// Whether a track contributes to the selected master input and Master processing.
///
/// A bus stem takes only the selected bus return. Pre-fader sends and plug-in
/// output buses bypass source mute/solo, but every subsequent route still has
/// to reach that return. The Master chain always processes the selected return.
pub fn track_reaches_output_target(
    project: &Project,
    track: &float_core::Track,
    master_sum_target: Option<TrackId>,
) -> bool {
    let plan = SoloPlan::new(project);
    let output_enabled = |track: &float_core::Track| !track.mute() && plan.output_audible(track);
    let post_send_enabled = |track: &float_core::Track| !track.mute() && plan.send_audible(track);
    if project
        .tracks()
        .iter()
        .any(|track| track.kind() == TrackKind::Master && track.mute())
    {
        return false;
    }
    if track.kind() == TrackKind::Master {
        return true;
    }
    let mut pending = vec![track.id()];
    let mut visited = Vec::new();
    while let Some(id) = pending.pop() {
        if visited.contains(&id) {
            continue;
        }
        visited.push(id);
        let Some(source) = project.track(id) else {
            continue;
        };
        let direct = output_enabled(source);
        let post_send = post_send_enabled(source);
        let group_bus = plan.group_bus_of(id);
        // 描画側と同じ規則: マスター出力を止められたグループバスには、
        // リターンSoloの間もメンバーが届く（グループのセンドだけが鳴る）。
        let feeds_silenced_group = post_send
            && group_bus
                .and_then(|bus| project.track(bus))
                .is_some_and(|bus| !plan.output_audible(bus));
        if direct && master_sum_target == Some(id) {
            return true;
        }
        if let Some(bus) = group_bus {
            if direct || feeds_silenced_group {
                pending.push(bus);
            }
        } else if direct && master_sum_target.is_none_or(|target| target == id) {
            return true;
        }
        for send in project.mixer().sends() {
            if send.source != id
                || !send.enabled
                || !(post_send || send.pre_fader || send.source_output.is_some())
            {
                continue;
            }
            let Some(destination) = project.track(send.destination) else {
                continue;
            };
            // Ordinary sends feed only buses. Plug-in input routes also feed
            // Audio/MIDI chains; a plug-in output itself bypasses source mix.
            if matches!(
                source.kind(),
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
            ) && (destination.kind() == TrackKind::Bus
                || (send.destination_input.is_some()
                    && matches!(destination.kind(), TrackKind::Audio | TrackKind::Midi)))
            {
                pending.push(destination.id());
            }
        }
    }
    false
}

pub(crate) struct CapturedSandboxBoundary {
    pub(crate) instance: InstanceId,
    pub(crate) chain: Arc<SandboxGainChain>,
    pub(crate) token: float_plugin_sandbox::SandboxEditorCaptureToken,
    pub(crate) readings: std::collections::BTreeMap<u32, Result<Option<f64>, ()>>,
}

impl CapturedSandboxBoundary {
    // Same callback reservation as save_state; the Service checks the token
    // again before adoption. Never wait for child IPC on async completion.
    pub(crate) fn capture(
        instance: InstanceId,
        chain: &Arc<SandboxGainChain>,
        token: float_plugin_sandbox::SandboxEditorCaptureToken,
        effect: Option<&float_core::EffectInstance>,
        deadline: Option<std::time::Instant>,
    ) -> Self {
        let mut readings = Default::default();
        if token.requires_authoritative_commit()
            && let Some(effect) = effect
        {
            let ids = effect
                .params()
                .keys()
                .filter_map(|k| sandbox_parameter_id(k))
                .collect::<Vec<_>>();
            readings = chain.read_overrides(&ids, deadline);
        }
        Self {
            instance,
            chain: Arc::clone(chain),
            token,
            readings,
        }
    }
    pub(crate) fn incomplete(&self) -> bool {
        self.readings.values().any(Result::is_err)
    }
}

enum PluginPreloadKind<'a> {
    Vst3 {
        bundle: PathBuf,
        class_id: Option<String>,
    },
    Au(&'a float_core::EffectInstance, TrackKind),
    Clap(PathBuf),
}

struct PluginPreloadTask<'a> {
    instance: InstanceId,
    kind: PluginPreloadKind<'a>,
    identity: ForeignStartIdentity,
    remember_failure: bool,
}

/// Everything a sandbox start depends on besides machine load.
///
/// A start that the child refused stays refused while this is unchanged, so it
/// is not attempted again until the bundle is replaced, the preparation
/// settings change, or the user asks for a retry.
#[derive(Clone, Debug, PartialEq)]
struct ForeignStartIdentity {
    plugin_id: float_core::PluginId,
    bundle: Option<(PathBuf, Option<std::time::SystemTime>)>,
    class_id: Option<String>,
    sample_rate: u32,
    vst3_process_mode: float_plugin_sandbox::Vst3ProcessMode,
    offline_rendering: bool,
}

struct ForeignStartFailure {
    identity: ForeignStartIdentity,
    message: String,
}

/// Sandbox starts the child itself refused, by effect instance.
#[derive(Default)]
struct ForeignStartFailures {
    entries: HashMap<InstanceId, ForeignStartFailure>,
}

// Only private AU and external CLAP candidates support per-ID absence replies.
fn restore_plain_overrides(chain: &SandboxGainChain, effect: &float_core::EffectInstance) -> bool {
    let mut rejected = Vec::new();
    let parse = if chain.is_clap_child() {
        external_clap_parameter_id
    } else {
        sandbox_parameter_id
    };
    for (key, &value) in effect.params() {
        let Some(parameter_id) = parse(key) else {
            return false;
        };
        let event = SandboxParameterEvent {
            sample_offset: 0,
            parameter_id,
            value,
        };
        if !chain.parameter_event_is_valid(event) {
            rejected.push(parameter_id);
        } else if chain.is_clap_child() && chain.flush_clap_parameter(event).is_err()
            || !chain.is_clap_child() && !chain.push_parameter_event(event)
        {
            return false;
        }
    }
    // A rejected value can also mean out of range. Ask once per batch, off RT.
    let replies = chain.read_overrides(&rejected, None);
    rejected.iter().all(|id| replies.get(id) == Some(&Ok(None)))
}

fn restore_au_state(
    chain: &SandboxGainChain,
    instance_id: InstanceId,
    state: Option<&[u8]>,
) -> Result<(), GraphCompileWarning> {
    if let Some(state) = state {
        chain.load_state(state).map_err(|_| GraphCompileWarning {
            code: "plugin_state_load_failed",
            instance_id,
        })?;
    }
    Ok(())
}

struct PreloadedProcessor {
    chain: Arc<SandboxGainChain>,
    au_restore: AuRestore,
}

enum AuRestore {
    Pending,
    MissingDocument(GraphCompileWarning),
    Attempted(Result<(), GraphCompileWarning>),
}

fn preload_foreign_processors(
    compiler: &GraphCompiler,
    project: &Project,
    pool: &BuiltinProcessorPool,
    block_frames: usize,
    clap_binaries: &HashMap<InstanceId, ClapBinary>,
) -> HashMap<InstanceId, Result<PreloadedProcessor, String>> {
    let mut tasks = VecDeque::new();
    let mut known_failures = HashMap::new();
    for track in project.tracks() {
        for effect in track.chain() {
            if compiler.offline_stop_requested() {
                return known_failures;
            }
            if pool.offline_start_failures.contains_key(&effect.id())
                || compiler
                    .disabled_backends
                    .contains(effect.plugin_id().backend)
                || compiler.disabled_plugins.contains(&format!(
                    "{}:{}",
                    match effect.plugin_id().backend {
                        float_core::PluginBackendKind::BuiltIn => "builtin",
                        float_core::PluginBackendKind::Clap => "clap",
                        float_core::PluginBackendKind::Vst3 => "vst3",
                        float_core::PluginBackendKind::Au => "au",
                    },
                    effect.plugin_id().id
                ))
                || pool
                    .adopt_foreign(
                        effect,
                        project.meta().sample_rate(),
                        block_frames,
                        clap_binaries.get(&effect.id()),
                        compiler.offline_rendering,
                    )
                    .is_some()
            {
                continue;
            }
            let kind = match effect.plugin_id().backend {
                float_core::PluginBackendKind::Vst3
                    if effect.plugin_id().id != "dev.floatdaw.sandbox-gain-test"
                        && effect.plugin_id().id != "dev.floatdaw.sandbox-gain"
                        && effect.plugin_id().id != CONTEXT_GAIN_TEST_PLUGIN_ID
                        && effect.plugin_id().id != RESET_TEST_PLUGIN_ID
                        && effect.plugin_id().id != MULTIBUS_TEST_PLUGIN_ID =>
                {
                    let Some(target) = float_plugin::resolve_vst3_target(&effect.plugin_id().id)
                    else {
                        continue;
                    };
                    PluginPreloadKind::Vst3 {
                        bundle: target.bundle,
                        class_id: target.class_id,
                    }
                }
                float_core::PluginBackendKind::Au => PluginPreloadKind::Au(effect, track.kind()),
                float_core::PluginBackendKind::Clap => {
                    let Some((bundle, _)) = clap_binaries.get(&effect.id()) else {
                        continue;
                    };
                    PluginPreloadKind::Clap(bundle.clone())
                }
                _ => continue,
            };
            let identity = ForeignStartIdentity {
                plugin_id: effect.plugin_id().clone(),
                bundle: match &kind {
                    PluginPreloadKind::Vst3 { bundle, .. } => Some((
                        bundle.clone(),
                        std::fs::metadata(bundle)
                            .and_then(|metadata| metadata.modified())
                            .ok(),
                    )),
                    PluginPreloadKind::Clap(_) => clap_binaries.get(&effect.id()).cloned(),
                    PluginPreloadKind::Au(..) => None,
                },
                class_id: match &kind {
                    PluginPreloadKind::Vst3 { class_id, .. } => class_id.clone(),
                    PluginPreloadKind::Au(..) | PluginPreloadKind::Clap(_) => None,
                },
                sample_rate: project.meta().sample_rate(),
                vst3_process_mode: compiler.vst3_process_mode,
                offline_rendering: compiler.offline_rendering,
            };
            // An edit elsewhere in the project recompiles the whole graph. A
            // plug-in whose child refused to start would otherwise be spawned
            // again on every such edit, delaying each one by the failed starts.
            if let Some(message) = compiler.known_foreign_start_failure(effect.id(), &identity) {
                known_failures.insert(effect.id(), Err(message));
                continue;
            }
            tasks.push_back(PluginPreloadTask {
                instance: effect.id(),
                // A proposal may probe even an optional lane-only replacement.
                remember_failure: !(matches!(kind, PluginPreloadKind::Clap(_))
                    && (pool.propose_clap_updates
                        || pool.attempt_local_clap_starts.contains(&effect.id()))),
                kind,
                identity,
            });
        }
    }
    if tasks.is_empty() {
        return known_failures;
    }

    let workers = tasks.len().min(MAX_CONCURRENT_PLUGIN_STARTS);
    let tasks = Mutex::new(tasks);
    let results = Mutex::new(HashMap::with_capacity(workers));
    let sample_rate = f64::from(project.meta().sample_rate());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while !compiler.offline_stop_requested() {
                    let task = tasks.lock().expect("plugin preload task lock").pop_front();
                    let Some(task) = task else {
                        break;
                    };
                    let mut au_restore = AuRestore::Pending;
                    let result = match task.kind {
                        PluginPreloadKind::Vst3 { bundle, class_id } => {
                            let options = float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate,
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                vst3_process_mode: compiler.vst3_process_mode,
                                offline_rendering: compiler.offline_rendering,
                                ..Default::default()
                            };
                            SandboxGainChain::new_vst3_with_offline_stop(
                                bundle,
                                class_id.as_deref(),
                                options,
                                compiler.offline_cancelled.clone(),
                            )
                        }
                        PluginPreloadKind::Clap(bundle) => {
                            SandboxGainChain::new_clap_with_offline_stop(
                                bundle,
                                &task.identity.plugin_id.id,
                                float_plugin_sandbox::SandboxPrepareOptions {
                                    sample_rate,
                                    max_block_frames:
                                        float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                    offline_rendering: compiler.offline_rendering,
                                    ..Default::default()
                                },
                                compiler.offline_cancelled.clone(),
                            )
                        }
                        PluginPreloadKind::Au(effect, track_kind) => {
                            let component_id = &effect.plugin_id().id;
                            // Have the document ready before starting the MusicDevice.
                            // Waiting for unrelated children after READY can race a
                            // sampler's asynchronous choice of its default patch (#210).
                            let state = if component_id.starts_with("aumu:") {
                                match compiler.plugin_state(effect) {
                                    Ok(bytes) => bytes,
                                    Err(warning) => {
                                        au_restore = AuRestore::MissingDocument(warning);
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            let options = float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate,
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                offline_rendering: compiler.offline_rendering,
                                ..Default::default()
                            };
                            let result = SandboxGainChain::new_au_with_offline_stop(
                                component_id,
                                options,
                                compiler.offline_cancelled.clone(),
                            );
                            if let (Ok(chain), Some(state)) = (&result, state)
                                && !compiler.offline_stop_requested()
                                && (compiler.profile != CompileProfile::SemanticMusicMaking
                                    || validate_music_au_chain(chain, track_kind).is_ok())
                            {
                                au_restore = AuRestore::Attempted(restore_au_state(
                                    chain,
                                    effect.id(),
                                    Some(&state),
                                ));
                            }
                            result
                        }
                    }
                    .map(|chain| PreloadedProcessor {
                        chain: Arc::new(chain),
                        au_restore,
                    })
                    .map_err(|error| {
                        let message = error.to_string();
                        if task.remember_failure
                            && error.is_child_startup_exit()
                            && !compiler.offline_stop_requested()
                        {
                            compiler.remember_foreign_start_failure(
                                task.instance,
                                task.identity,
                                message.clone(),
                            );
                        }
                        message
                    });
                    results
                        .lock()
                        .expect("plugin preload results lock")
                        .insert(task.instance, result);
                }
            });
        }
    });
    let mut results = results
        .into_inner()
        .expect("plugin preload results lock poisoned");
    results.extend(known_failures);
    results
}

/// Service-owned project media buffers available to `GraphCompiler`.
pub type PlaybackMedia = HashMap<MediaId, MediaBuffer>;

/// Semantic role of a negotiated plug-in bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginBusRole {
    /// Primary program input or output.
    Main,
    /// Auxiliary sidechain input.
    Sidechain,
    /// Auxiliary output.
    Auxiliary,
}

/// One negotiated audio bus exposed by a plugin adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginBusInfo {
    /// Zero-based bus index.
    pub index: u32,
    /// Number of channels; only mono and stereo are currently supported.
    pub channels: u32,
    /// Adapter-provided display name.
    pub name: String,
    /// Semantic role reported by the adapter.
    pub role: PluginBusRole,
    /// Whether this bus is active in the negotiated layout.
    pub active: bool,
    /// Whether this is the main bus.
    pub is_main: bool,
    /// Whether this is a sidechain input.
    pub is_sidechain: bool,
    /// Whether the adapter accepts mono for this bus.
    pub supports_mono: bool,
    /// Whether the adapter accepts stereo for this bus.
    pub supports_stereo: bool,
}

/// Non-RT plugin bus layout supplied by the adapter during graph compilation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginBusDescriptor {
    /// Input buses, including sidechain inputs.
    pub inputs: Vec<PluginBusInfo>,
    /// Output buses, including auxiliary outputs.
    pub outputs: Vec<PluginBusInfo>,
    /// Reported plugin latency used by path planning.
    pub latency_samples: u32,
}

/// Explicit channel adaptation selected by the graph planner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginBusChannelMode {
    /// Source and destination have the same channel count.
    Native,
    /// Mono source is duplicated to a stereo destination.
    MonoToStereo,
    /// Stereo source is downmixed to a mono destination.
    StereoToMono,
}

/// One validated, pre-RT bus binding plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginBusRoutePlan {
    /// Source track and output endpoint.
    pub source: TrackId,
    /// Destination track and input endpoint.
    pub destination: TrackId,
    /// Optional source output endpoint. `None` means the track's main output.
    pub source_output: Option<PluginBusPort>,
    /// Optional destination input endpoint. `None` means the track's main input.
    pub destination_input: Option<PluginBusPort>,
    /// Explicit channel conversion required by this route.
    pub channel_mode: PluginBusChannelMode,
    /// Combined source and destination plugin latency for PDC planning.
    pub path_latency_samples: u32,
}

/// Compile-time allocation request for one plugin bus route buffer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PluginBusRouteBufferConfig {
    /// Maximum frames processed by one RT block.
    pub max_frames: usize,
    /// Delay applied to this route for path PDC.
    pub delay_samples: usize,
    /// Whether the route is active.
    pub enabled: bool,
    /// Linear route gain.
    pub gain: f32,
    /// Explicit source/destination channel conversion.
    pub channel_mode: PluginBusChannelMode,
}

/// Preallocated route storage for auxiliary outputs and sidechain inputs.
pub struct PluginBusRouteBuffers {
    routes: Vec<PluginBusRouteBuffer>,
}

struct PluginBusRouteBuffer {
    samples: Vec<AtomicStereoSample>,
    delay: Vec<AtomicStereoSample>,
    cursor: usize,
    config: PluginBusRouteBufferConfig,
}

impl PluginBusRouteBuffers {
    /// Allocates all route and delay storage outside the RT callback.
    pub fn new(configs: &[PluginBusRouteBufferConfig]) -> Result<Self, GraphCompileError> {
        let mut routes = Vec::new();
        routes.try_reserve(configs.len()).map_err(|_| {
            GraphCompileError::InvalidPluginBusRoute("route buffer allocation failed")
        })?;
        for config in configs {
            if config.max_frames == 0
                || config.max_frames > MAX_PLUGIN_BUS_BUFFER_FRAMES
                || !config.gain.is_finite()
            {
                return Err(GraphCompileError::InvalidPluginBusRoute(
                    "route buffer requires nonzero frames and finite gain",
                ));
            }
            let delay_len = config
                .delay_samples
                .checked_add(config.max_frames)
                .ok_or(GraphCompileError::InvalidPluginBusRoute(
                    "route buffer size overflow",
                ))?
                .max(1);
            let mut samples = Vec::new();
            samples.try_reserve(config.max_frames).map_err(|_| {
                GraphCompileError::InvalidPluginBusRoute("route buffer allocation failed")
            })?;
            samples.resize_with(config.max_frames, AtomicStereoSample::default);
            let mut delay = Vec::new();
            delay.try_reserve(delay_len).map_err(|_| {
                GraphCompileError::InvalidPluginBusRoute("route buffer allocation failed")
            })?;
            delay.resize_with(delay_len, AtomicStereoSample::default);
            routes.push(PluginBusRouteBuffer {
                samples,
                delay,
                cursor: 0,
                config: *config,
            });
        }
        Ok(Self { routes })
    }

    /// Clears one block without allocating.
    pub fn clear(&self, route: usize, frames: usize) {
        let buffer = &self.routes[route];
        for sample in buffer.samples.iter().take(frames) {
            sample.store(0.0, 0.0);
        }
    }

    /// Writes one source frame, applying explicit mono/stereo conversion.
    pub fn write(&self, route: usize, frame: usize, left: f32, right: f32) {
        let buffer = &self.routes[route];
        let (left, right) = match buffer.config.channel_mode {
            PluginBusChannelMode::Native => (left, right),
            PluginBusChannelMode::MonoToStereo => (left, left),
            PluginBusChannelMode::StereoToMono => {
                let mono = (left + right) * 0.5;
                (mono, mono)
            }
        };
        buffer.samples[frame].store(left, right);
    }

    /// Advances route delay rings by the actual completed block size.
    pub fn finish_block(&mut self, frames: usize) {
        for buffer in &mut self.routes {
            buffer.cursor =
                (buffer.cursor + frames.min(buffer.config.max_frames)) % buffer.delay.len();
        }
    }

    /// Mixes one delayed route frame into a destination sidechain/input buffer.
    pub fn mix_into(&mut self, route: usize, frame: usize, left: &mut f32, right: &mut f32) {
        let buffer = &mut self.routes[route];
        let (source_left, source_right) = buffer.samples[frame].load();
        let delay_index = (buffer.cursor + frame) % buffer.delay.len();
        buffer.delay[delay_index].store(source_left, source_right);
        let read_index = (delay_index + buffer.delay.len()
            - buffer.config.delay_samples % buffer.delay.len())
            % buffer.delay.len();
        let (delayed_left, delayed_right) = buffer.delay[read_index].load();
        if buffer.config.enabled {
            *left += delayed_left * buffer.config.gain;
            *right += delayed_right * buffer.config.gain;
        }
    }
}

/// Validates one persisted plugin bus route against adapter descriptors without touching RT state.
pub fn plan_plugin_bus_routes(
    project: &Project,
    descriptors: &HashMap<InstanceId, PluginBusDescriptor>,
) -> Result<Vec<PluginBusRoutePlan>, GraphCompileError> {
    let mut plans = Vec::new();
    for route in project.mixer().sends() {
        if route.source_output.is_none() && route.destination_input.is_none() {
            continue;
        }
        if route.source == route.destination {
            return Err(GraphCompileError::InvalidPluginBusRoute(
                "plugin bus route cannot target its source track",
            ));
        }
        let source_track =
            project
                .track(route.source)
                .ok_or(GraphCompileError::InvalidPluginBusRoute(
                    "source track is missing",
                ))?;
        let destination_track =
            project
                .track(route.destination)
                .ok_or(GraphCompileError::InvalidPluginBusRoute(
                    "destination track is missing",
                ))?;
        let source_desc = route
            .source_output
            .as_ref()
            .map(|port| {
                descriptors
                    .get(&port.instance)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "source plugin bus descriptor is missing",
                    ))
            })
            .transpose()?;
        let destination_desc = route
            .destination_input
            .as_ref()
            .map(|port| {
                descriptors
                    .get(&port.instance)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "destination plugin bus descriptor is missing",
                    ))
            })
            .transpose()?;
        if let Some(port) = &route.source_output
            && !source_track
                .chain()
                .iter()
                .any(|effect| effect.id() == port.instance)
        {
            return Err(GraphCompileError::InvalidPluginBusRoute(
                "source plugin bus instance is not on its route track",
            ));
        }
        if let Some(port) = &route.destination_input
            && !destination_track
                .chain()
                .iter()
                .any(|effect| effect.id() == port.instance)
        {
            return Err(GraphCompileError::InvalidPluginBusRoute(
                "destination plugin bus instance is not on its route track",
            ));
        }
        let output_channels = route
            .source_output
            .as_ref()
            .map(|port| {
                source_desc
                    .expect("source descriptor was resolved")
                    .outputs
                    .iter()
                    .find(|bus| bus.index == port.bus)
                    .map(|bus| bus.channels)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "source output bus is unavailable",
                    ))
            })
            .transpose()?
            .unwrap_or(2);
        let input_channels = route
            .destination_input
            .as_ref()
            .map(|port| {
                destination_desc
                    .expect("destination descriptor was resolved")
                    .inputs
                    .iter()
                    .find(|bus| bus.index == port.bus)
                    .map(|bus| bus.channels)
                    .ok_or(GraphCompileError::InvalidPluginBusRoute(
                        "destination input bus is unavailable",
                    ))
            })
            .transpose()?
            .unwrap_or(2);
        let channel_mode = channel_mode_for(output_channels, input_channels)?;
        plans.push(PluginBusRoutePlan {
            source: route.source,
            destination: route.destination,
            source_output: route.source_output.clone(),
            destination_input: route.destination_input.clone(),
            channel_mode,
            path_latency_samples: source_desc
                .map_or(0, |d| d.latency_samples)
                .saturating_add(destination_desc.map_or(0, |d| d.latency_samples)),
        });
    }
    Ok(plans)
}

/// Computes the complete upstream latency for one route in the bus graph.
///
/// `edges` contains source, destination, and whether the send is enabled. The
/// returned value includes every enabled upstream track latency and the route
/// destination latency; it is evaluated during graph compilation, never on RT.
pub fn plan_bus_path_latency(
    source: TrackId,
    destination: TrackId,
    edges: &[(TrackId, TrackId, bool)],
    track_latencies: &HashMap<TrackId, u32>,
) -> Result<u32, GraphCompileError> {
    fn path_latency(
        node: TrackId,
        destination: TrackId,
        edges: &[(TrackId, TrackId, bool)],
        track_latencies: &HashMap<TrackId, u32>,
        visiting: &mut Vec<TrackId>,
    ) -> Result<Option<u32>, GraphCompileError> {
        if visiting.contains(&node) {
            return Err(GraphCompileError::RoutingCycle);
        }
        visiting.push(node);
        let own = track_latencies.get(&node).copied().unwrap_or(0);
        if node == destination {
            visiting.pop();
            return Ok(Some(own));
        }
        let mut downstream = None;
        let mut saw_cycle = false;
        for (_, child, _) in edges
            .iter()
            .filter(|(parent, _, enabled)| *enabled && *parent == node)
        {
            match path_latency(*child, destination, edges, track_latencies, visiting) {
                Ok(Some(latency)) => downstream = Some(downstream.unwrap_or(0).max(latency)),
                Ok(None) => {}
                Err(GraphCompileError::RoutingCycle) => saw_cycle = true,
                Err(error) => return Err(error),
            }
        }
        visiting.pop();
        match downstream {
            Some(latency) => Ok(Some(own.saturating_add(latency))),
            None if saw_cycle => Err(GraphCompileError::RoutingCycle),
            None => Ok(None),
        }
    }

    let mut visiting = Vec::new();
    path_latency(source, destination, edges, track_latencies, &mut visiting)?.ok_or(
        GraphCompileError::InvalidPluginBusRoute("destination is not reachable from source"),
    )
}

fn channel_mode_for(
    output_channels: u32,
    input_channels: u32,
) -> Result<PluginBusChannelMode, GraphCompileError> {
    match (output_channels, input_channels) {
        (1, 1) | (2, 2) => Ok(PluginBusChannelMode::Native),
        (1, 2) => Ok(PluginBusChannelMode::MonoToStereo),
        (2, 1) => Ok(PluginBusChannelMode::StereoToMono),
        _ => Err(GraphCompileError::InvalidPluginBusRoute(
            "plugin bus channel count must be mono or stereo",
        )),
    }
}

fn plugin_bus_info(bus: &float_plugin_sandbox::SandboxBusDescriptor) -> PluginBusInfo {
    let role = match bus.role {
        SandboxBusRole::Main => PluginBusRole::Main,
        SandboxBusRole::Sidechain => PluginBusRole::Sidechain,
        SandboxBusRole::Auxiliary => PluginBusRole::Auxiliary,
    };
    PluginBusInfo {
        index: bus.index,
        channels: bus.channels,
        name: bus.name.clone(),
        role,
        active: bus.active,
        is_main: matches!(role, PluginBusRole::Main),
        is_sidechain: matches!(role, PluginBusRole::Sidechain),
        supports_mono: bus.channels == 1,
        supports_stereo: bus.channels == 2,
    }
}

#[cfg(test)]
mod plugin_bus_planner_tests {
    use super::*;

    #[test]
    fn offline_compiler_changes_only_its_own_foreign_plugin_mode() {
        let live = GraphCompiler::new();
        let offline = live.clone().with_offline_rendering();
        assert_eq!(
            live.vst3_process_mode,
            float_plugin_sandbox::Vst3ProcessMode::Realtime
        );
        assert!(!live.offline_rendering);
        assert_eq!(
            offline.vst3_process_mode,
            float_plugin_sandbox::Vst3ProcessMode::Offline
        );
        assert!(offline.offline_rendering);
    }

    #[test]
    fn offline_mode_warning_distinguishes_confirmed_and_fallback_children() {
        assert_eq!(offline_mode_warning_code(Some(true)), None);
        assert_eq!(
            offline_mode_warning_code(Some(false)),
            Some("plugin_offline_render_unsupported")
        );
        assert_eq!(
            offline_mode_warning_code(None),
            Some("plugin_offline_render_mode_unverified")
        );
    }

    #[test]
    fn planner_requires_explicit_mono_conversion_direction() {
        assert_eq!(
            channel_mode_for(1, 2).unwrap(),
            PluginBusChannelMode::MonoToStereo
        );
        assert_eq!(
            channel_mode_for(2, 1).unwrap(),
            PluginBusChannelMode::StereoToMono
        );
        assert!(channel_mode_for(4, 2).is_err());
    }

    #[test]
    fn path_latency_includes_all_upstream_bus_stages_and_rejects_cycles() {
        let a = TrackId::from_uuid(uuid::Uuid::from_u128(1));
        let b = TrackId::from_uuid(uuid::Uuid::from_u128(2));
        let c = TrackId::from_uuid(uuid::Uuid::from_u128(3));
        let mut latencies = HashMap::new();
        latencies.insert(a, 10);
        latencies.insert(b, 20);
        latencies.insert(c, 30);
        let edges = vec![(a, b, true), (b, c, true)];
        assert_eq!(plan_bus_path_latency(a, c, &edges, &latencies).unwrap(), 60);
        let cyclic = vec![(a, b, true), (b, a, true)];
        assert_eq!(
            plan_bus_path_latency(a, c, &cyclic, &latencies),
            Err(GraphCompileError::RoutingCycle)
        );
    }

    #[test]
    fn path_latency_uses_only_reaching_branch_and_maximizes_forked_dag() {
        let a = TrackId::from_uuid(uuid::Uuid::from_u128(11));
        let b = TrackId::from_uuid(uuid::Uuid::from_u128(12));
        let c = TrackId::from_uuid(uuid::Uuid::from_u128(13));
        let dead = TrackId::from_uuid(uuid::Uuid::from_u128(14));
        let e = TrackId::from_uuid(uuid::Uuid::from_u128(15));
        let mut latencies = HashMap::new();
        latencies.insert(a, 3);
        latencies.insert(b, 20);
        latencies.insert(c, 7);
        latencies.insert(dead, 10_000);
        latencies.insert(e, 2);
        let edges = vec![(a, b, true), (b, c, true), (a, c, true), (a, dead, true)];
        assert_eq!(plan_bus_path_latency(a, c, &edges, &latencies).unwrap(), 30);

        let unrelated_cycle = vec![
            (a, c, true),
            (a, dead, true),
            (dead, e, true),
            (e, dead, true),
        ];
        assert_eq!(
            plan_bus_path_latency(a, c, &unrelated_cycle, &latencies).unwrap(),
            10
        );
    }

    #[test]
    fn path_latency_rejects_cycle_when_it_is_the_only_route() {
        let a = TrackId::from_uuid(uuid::Uuid::from_u128(21));
        let b = TrackId::from_uuid(uuid::Uuid::from_u128(22));
        let c = TrackId::from_uuid(uuid::Uuid::from_u128(23));
        let edges = vec![(a, b, true), (b, a, true)];
        assert_eq!(
            plan_bus_path_latency(a, c, &edges, &HashMap::new()),
            Err(GraphCompileError::RoutingCycle)
        );
    }

    #[test]
    fn route_buffers_apply_gain_mute_conversion_and_one_sample_pdc() {
        let mut buffers = PluginBusRouteBuffers::new(&[
            PluginBusRouteBufferConfig {
                max_frames: 4,
                delay_samples: 1,
                enabled: true,
                gain: 0.5,
                channel_mode: PluginBusChannelMode::StereoToMono,
            },
            PluginBusRouteBufferConfig {
                max_frames: 4,
                delay_samples: 0,
                enabled: true,
                gain: 1.0,
                channel_mode: PluginBusChannelMode::MonoToStereo,
            },
        ])
        .unwrap();
        buffers.clear(0, 4);
        buffers.write(0, 0, 1.0, 0.0);
        let mut outputs = Vec::new();
        for frame in 0..2 {
            let mut left = 0.0;
            let mut right = 0.0;
            buffers.mix_into(0, frame, &mut left, &mut right);
            outputs.push((left, right));
        }
        assert_eq!(outputs[0], (0.0, 0.0));
        assert_eq!(outputs[1], (0.25, 0.25));
        buffers.finish_block(2);
        buffers.clear(0, 2);
        buffers.write(0, 0, 2.0, -2.0);
        let mut left = 0.0;
        let mut right = 0.0;
        buffers.mix_into(0, 0, &mut left, &mut right);
        assert_eq!((left, right), (0.0, 0.0));
        buffers.finish_block(1);
        buffers.write(1, 0, 1.0, -1.0);
        let mut left = 0.0;
        let mut right = 0.0;
        buffers.mix_into(1, 0, &mut left, &mut right);
        assert_eq!((left, right), (1.0, 1.0));
        assert!(
            PluginBusRouteBuffers::new(&[PluginBusRouteBufferConfig {
                max_frames: 0,
                delay_samples: 0,
                enabled: true,
                gain: 1.0,
                channel_mode: PluginBusChannelMode::Native,
            }])
            .is_err()
        );
    }
}

/// v3 §5 graph compilation failure.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum GraphCompileError {
    /// A static support profile rejected a project feature before processor construction.
    #[error("strict supported profile rejects {feature}: {reason}")]
    UnsupportedProfile {
        /// Project feature that the selected profile does not qualify.
        feature: &'static str,
        /// Why the feature is outside the profile.
        reason: &'static str,
    },
    /// An audio clip referenced a buffer not loaded by the media Service.
    #[error("media {0:?} is not loaded for playback")]
    MissingMedia(MediaId),
    /// A clip could not obtain its independent streaming read-ahead cursor.
    #[error("media read-ahead cursor could not be created")]
    MediaReadAhead,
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
    /// A timeline value overflowed or could not be represented.
    #[error("invalid compiled timeline range")]
    InvalidTimelineRange,
    /// The owner cancelled a detached offline compile.
    #[error("offline graph preparation cancelled")]
    OfflineCancelled,
    /// A BuiltIn processor could not be instantiated from persisted project data.
    #[error("plug-in {plugin_id} could not be compiled: {message}")]
    Plugin {
        /// Stable plug-in identifier.
        plugin_id: String,
        /// Structured backend error rendered without retaining an allocation-prone source.
        message: String,
    },
    /// A content-addressed plug-in state could not be loaded or verified.
    #[error("plug-in state {hash} could not be loaded: {message}")]
    PluginState {
        /// Requested state digest.
        hash: String,
        /// Persistence or state-decoding failure.
        message: String,
    },
    /// A live external plug-in could not provide its opaque state for persistence.
    #[error("live plug-in {instance:?} state capture failed: {message}")]
    PluginStateCapture {
        /// Runtime effect instance whose state could not be captured.
        instance: InstanceId,
        /// Sanitized backend failure.
        message: String,
    },
    /// Persisted bus sends contained a cycle that command validation should reject.
    #[error("bus send routing contains a cycle")]
    RoutingCycle,
    /// A persisted plugin bus route failed descriptor or channel validation.
    #[error("invalid plugin bus route: {0}")]
    InvalidPluginBusRoute(&'static str),
    /// The exact path latency cannot be represented by the preallocated delay lines.
    #[error("PDC requires {required_frames} frames, capacity is {capacity_frames}")]
    PdcCapacityExceeded {
        /// Largest planned delay required by a track or send edge.
        required_frames: u32,
        /// Maximum delay that the graph can prepare.
        capacity_frames: u32,
    },
    /// The compiled graph's planned mix, route-delay and transport buffers exceed their budget.
    #[error("planned graph buffers require {required_bytes} bytes, budget is {budget_bytes}")]
    BufferBudgetExceeded {
        /// Bytes required by the preallocated track buffers.
        required_bytes: usize,
        /// Maximum bytes allowed for those buffers.
        budget_bytes: usize,
    },
    /// The candidate differs from the immutable semantic or buffer plan prepared by the compiler.
    #[error("compiled graph does not match its prepared publication contract")]
    PreparedContractMismatch,
}

/// One graph fidelity warning associated with an effect instance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphCompileWarning {
    /// Stable machine-readable warning code.
    pub code: &'static str,
    /// Affected effect instance.
    pub instance_id: InstanceId,
}

fn au_offline_mode_warning(
    instance_id: InstanceId,
    chain: &SandboxGainChain,
) -> Option<GraphCompileWarning> {
    offline_mode_warning_code(chain.offline_rendering_enabled())
        .map(|code| GraphCompileWarning { code, instance_id })
}

fn offline_mode_warning_code(enabled: Option<bool>) -> Option<&'static str> {
    match enabled {
        Some(true) => None,
        Some(false) => Some("plugin_offline_render_unsupported"),
        None => Some("plugin_offline_render_mode_unverified"),
    }
}

/// Runtime health for one plug-in instance in the compiled graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginHealthSnapshot {
    /// Affected effect instance.
    pub instance_id: InstanceId,
    /// Current sandbox health classification.
    pub health: PluginHealth,
    /// Sanitized, stable failure code for UI and automation diagnostics.
    pub reason: Option<String>,
    /// Whether the plugin's latency is clamped because it exceeds MAX_SANDBOX_LATENCY_SAMPLES.
    pub latency_clamped: bool,
    /// The raw (unclamped) latency reported by the plugin.
    pub raw_latency: u32,
    /// Whether both Linux sandbox mappings are locked, if a transport exists.
    #[cfg(target_os = "linux")]
    pub transport_locked: Option<bool>,
    /// Lifetime count of missed sandbox output blocks; separate from device xruns.
    pub underruns: u64,
    /// The plug-in's current latency differs from the latency this graph was
    /// planned with and the graph cannot re-plan in place (Music's prepared
    /// semantic plan). The Service recompiles to re-plan PDC, as Legacy does.
    pub latency_replan_required: bool,
}

/// Explicit, local CLAP discovery scope. Absent by default. Project data can
/// select only a verified descriptor ID, never a search root or a binary.
#[derive(Clone, Debug)]
pub struct ExternalClapCatalog {
    /// Ordered roots used by the scanner.
    pub directories: Vec<PathBuf>,
    /// Cache populated by the isolated scanner for these roots.
    pub cache_directory: PathBuf,
}

impl ExternalClapCatalog {
    pub(crate) fn resolve(&self, id: &str) -> Option<float_plugin::PluginDescriptor> {
        float_plugin::resolve_clap_descriptor_in(id, &self.directories, &self.cache_directory)
    }
}

pub(crate) type ClapBinary = (PathBuf, Option<std::time::SystemTime>);

/// v3 §5 Service-side compiler from immutable Project snapshot to direct RT references.
#[derive(Clone, Default)]
pub struct GraphCompiler {
    precompile_cache: Arc<Mutex<PrecompileCache>>,
    /// Skip optional reads after a hang or crash for the rest of this session.
    clap_snapshot_failures: Arc<Mutex<std::collections::HashSet<String>>>,
    /// Shared by clones, so a proposal compile and the commit compile agree.
    foreign_start_failures: Arc<Mutex<ForeignStartFailures>>,
    pub(crate) external_clap: Option<ExternalClapCatalog>,
    project_dir: Option<PathBuf>,
    staged_plugin_states: Option<Arc<HashMap<String, Vec<u8>>>>,
    captured_state_locations: HashMap<(InstanceId, String), PathBuf>,
    captured_effect_bindings: Vec<CapturedEffectBinding>,
    disabled_backends: DisabledPluginBackends,
    disabled_plugins: std::collections::HashSet<String>,
    /// Largest render block handed to a sandboxed plug-in; `0` means the default.
    max_block_frames: usize,
    /// Process mode for VST3 children created by this compiler.
    vst3_process_mode: float_plugin_sandbox::Vst3ProcessMode,
    /// Whether Audio Unit children should request the offline-render property.
    offline_rendering: bool,
    offline_cancelled: Option<Arc<AtomicBool>>,
    profile: CompileProfile,
}

#[derive(Clone)]
struct CapturedEffectBinding {
    before: float_core::EffectInstance,
    after: float_core::EffectInstance,
    state_ref: float_core::StateBlobRef,
    project_dir: PathBuf,
    verified_bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CompileProfile {
    #[default]
    LegacyCompatible,
    StrictSupported,
    SemanticTrackFader,
    SemanticMultiTrackFader,
    SemanticCompressorMakeup,
    SemanticTrackPan,
    SemanticBusFader,
    SemanticBusPan,
    SemanticSelfClap,
    SemanticMusicMaking,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct PrecompileKey {
    media: MediaId,
    source_identity: [u8; 32],
    source_start: usize,
    source_len: usize,
    sample_rate: u32,
    channels: u16,
    pitch_bits: u64,
    duration_bits: u64,
}

// A cached transform, its input and the pitch resampler's intermediate must
// each fit the cache budget *before* the DSP allocates. A musical loop also
// shares this budget across all distinct rendered durations of its source.
const MAX_PRECOMPILE_BYTES: usize = 256 * 1024 * 1024;

fn check_transform_size(key: PrecompileKey) -> Result<(), GraphCompileError> {
    let factor = f64::from_bits(key.duration_bits);
    let ratio = 2.0_f64.powf(f64::from_bits(key.pitch_bits) / 12.0);
    let frames = key.source_len as f64;
    let limit = MAX_PRECOMPILE_BYTES / size_of::<f32>() / usize::from(key.channels).max(1);
    if key.channels == 0
        || key.source_len > limit
        || !factor.is_finite()
        || factor < 0.0
        || !ratio.is_finite()
        || ratio <= 0.0
        || (frames / ratio).round() > limit as f64
        || (frames * factor).round() > limit as f64
    {
        return Err(GraphCompileError::InvalidTimelineRange);
    }
    Ok(())
}

#[derive(Default)]
struct PrecompileCache {
    values: HashMap<PrecompileKey, Arc<Vec<f32>>>,
    order: VecDeque<PrecompileKey>,
    bytes: usize,
}

impl PrecompileCache {
    fn get(&mut self, key: PrecompileKey) -> Option<Arc<Vec<f32>>> {
        let value = self.values.get(&key).cloned()?;
        if let Some(position) = self.order.iter().position(|candidate| *candidate == key) {
            self.order.remove(position);
        }
        self.order.push_back(key);
        Some(value)
    }

    fn insert(&mut self, key: PrecompileKey, value: Arc<Vec<f32>>) {
        const MAX_ENTRIES: usize = 64;
        const MAX_BYTES: usize = MAX_PRECOMPILE_BYTES;
        let value_bytes = value.len().saturating_mul(size_of::<f32>());
        if value_bytes > MAX_BYTES {
            return;
        }
        if let Some(previous) = self.values.remove(&key) {
            self.bytes = self.bytes.saturating_sub(previous.len() * size_of::<f32>());
            if let Some(position) = self.order.iter().position(|candidate| *candidate == key) {
                self.order.remove(position);
            }
        }
        if !self.values.contains_key(&key) {
            self.order.push_back(key);
        }
        self.bytes = self.bytes.saturating_add(value_bytes);
        self.values.insert(key, value);
        while self.order.len() > MAX_ENTRIES || self.bytes > MAX_BYTES {
            if let Some(oldest) = self.order.pop_front()
                && let Some(removed) = self.values.remove(&oldest)
            {
                self.bytes = self.bytes.saturating_sub(removed.len() * size_of::<f32>());
            }
        }
    }
}

#[cfg(test)]
thread_local! {
    // Only the test thread driving a cold, cancellable clip precompile installs a probe.
    static PRECOMPILE_DSP_POLL: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Lets a test observe cold clip precomputation running on a thread it does not own.
///
/// Export renders on its own thread, which a thread-local probe cannot reach. Observers are
/// keyed by the address of the cancellation flag, so tests running in parallel in this process
/// never see each other's precomputation.
#[cfg(test)]
pub(crate) mod precompile_poll_observers {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex, PoisonError};

    type Observer = Arc<dyn Fn() + Send + Sync>;

    static OBSERVERS: Mutex<Vec<(usize, Observer)>> = Mutex::new(Vec::new());

    /// Removes its observer when dropped.
    pub(crate) struct Registration(usize);

    impl Drop for Registration {
        fn drop(&mut self) {
            OBSERVERS
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .retain(|(key, _)| *key != self.0);
        }
    }

    /// Calls `observer` at every cancellation poll of a precomputation bound to `flag`.
    pub(crate) fn observe(
        flag: &Arc<AtomicBool>,
        observer: impl Fn() + Send + Sync + 'static,
    ) -> Registration {
        let key = Arc::as_ptr(flag) as usize;
        OBSERVERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((key, Arc::new(observer)));
        Registration(key)
    }

    pub(super) fn notify(flag: &Arc<AtomicBool>) {
        let key = Arc::as_ptr(flag) as usize;
        // Run the observer after releasing the registry; it may wait for the test thread.
        let observer = OBSERVERS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|(candidate, _)| *candidate == key)
            .map(|(_, observer)| Arc::clone(observer));
        if let Some(observer) = observer {
            observer();
        }
    }
}

#[cfg(test)]
mod precompile_cache_tests {
    use super::*;

    #[test]
    fn cancelled_offline_clip_precompile_is_not_cached_and_releases_analysis_slot() {
        use crate::{
            EngineService, EngineServiceError, EngineServiceThread, EngineServiceThreadError,
        };
        use float_core::{
            AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement,
            CommandBus, MediaAsset, MediaStorageMode, MixerState, ProjectId, ProjectMeta, TempoMap,
            TimeSignature, Track, TrackKind, TrackMixState,
        };
        use std::cell::Cell;
        use std::rc::Rc;
        use std::sync::mpsc;

        const SAMPLE_RATE: u32 = 8_000;
        const SOURCE_FRAMES: i64 = 30 * SAMPLE_RATE as i64;
        const RENDER_FRAMES: u64 = 512;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(1));
        let mut audio = AudioClipContent::new(
            media_id,
            SampleTime::ZERO,
            SOURCE_FRAMES,
            StretchMode::Rate(1.5),
        )
        .unwrap();
        audio.pitch_semitones = 12.0;
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(2)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(SOURCE_FRAMES * 3 / 2).unwrap(),
            ClipContent::Audio(audio),
            ClipFades::default(),
            float_core::Db::UNITY,
        )
        .unwrap();
        let track = Track::with_clips(
            TrackId::from_uuid(uuid::Uuid::from_u128(3)),
            TrackKind::Audio,
            "Cold precompile",
            vec![clip],
            TrackMixState::default(),
        );
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(4)),
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let pool = vec![MediaAsset::new(
            media_id,
            None,
            "media/proxy/source.wav",
            "fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )];
        let project = Project::new(
            meta.clone(),
            vec![track],
            MixerState::default(),
            pool.clone(),
        )
        .unwrap();
        // The live graph has no clips, so its shared precompile cache starts cold.
        let empty = Project::new(meta, vec![], MixerState::default(), pool).unwrap();
        let pcm: Arc<[f32]> = (0..SOURCE_FRAMES)
            .map(|frame| (frame % 127) as f32 / 127.0 - 0.5)
            .collect::<Vec<_>>()
            .into();
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new(pcm, 1, SAMPLE_RATE).unwrap(),
        )]);
        let spawn = || {
            let service =
                EngineService::new(CommandBus::new(empty.clone()), media.clone(), 16).unwrap();
            EngineServiceThread::spawn(service).unwrap()
        };
        let (service, _rt) = spawn();
        let (_, renderer) = service.offline_snapshot().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        let renderer = renderer.with_cancellation(Arc::clone(&flag));
        assert!(matches!(
            service.offline_snapshot(),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::OfflineRenderBusy
            ))
        ));

        let (request, ready) = mpsc::channel();
        let (confirm, confirmed) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            if ready.recv().is_ok() {
                flag.store(true, Ordering::Release);
                confirm.send(()).unwrap();
            }
        });
        let polls = Rc::new(Cell::new(0));
        PRECOMPILE_DSP_POLL.with(|probe| {
            let polls = Rc::clone(&polls);
            *probe.borrow_mut() = Some(Box::new(move || {
                polls.set(polls.get() + 1);
                if polls.get() == 5 {
                    request.send(()).unwrap();
                    confirmed.recv().unwrap();
                }
            }));
        });
        let cancelled = renderer.render_project_target(&project, 0, RENDER_FRAMES, None);
        PRECOMPILE_DSP_POLL.with(|probe| {
            probe.take();
        });
        worker.join().unwrap();
        assert!(
            matches!(
                cancelled,
                Err(EngineServiceError::Graph(
                    GraphCompileError::OfflineCancelled
                ))
            ),
            "cold clip render did not stop during precompile"
        );
        assert_eq!(
            polls.get(),
            5,
            "DSP must stop at the first poll observing cancellation"
        );
        drop(renderer);

        // A new slot and another DSP invocation prove the cancelled clip never entered the cache.
        let (_, retry) = service.offline_snapshot().unwrap();
        let retry = retry.with_cancellation(Arc::new(AtomicBool::new(false)));
        let retried_precompile = Rc::new(Cell::new(false));
        PRECOMPILE_DSP_POLL.with(|probe| {
            let observed = Rc::clone(&retried_precompile);
            *probe.borrow_mut() = Some(Box::new(move || observed.set(true)));
        });
        let actual = retry.render_project_target(&project, 0, RENDER_FRAMES, None);
        PRECOMPILE_DSP_POLL.with(|probe| {
            probe.take();
        });
        let actual = actual.unwrap();
        assert!(
            retried_precompile.get(),
            "cancelled clip must miss the cache again"
        );

        let (fresh, _fresh_rt) = spawn();
        let (_, uninterruptible) = fresh.offline_snapshot().unwrap();
        let expected = uninterruptible
            .render_project_target(&project, 0, RENDER_FRAMES, None)
            .unwrap();
        assert_eq!(actual.samples.len(), RENDER_FRAMES as usize * 2);
        assert!(actual.samples.iter().any(|sample| sample.abs() > 0.01));
        assert!(
            actual
                .samples
                .iter()
                .map(|s| s.to_bits())
                .eq(expected.samples.iter().map(|s| s.to_bits()))
        );
    }

    fn key(identity: u8) -> PrecompileKey {
        PrecompileKey {
            media: MediaId::from_uuid(uuid::Uuid::from_u128(1)),
            source_identity: [identity; 32],
            source_start: 0,
            source_len: 16,
            sample_rate: 48_000,
            channels: 2,
            pitch_bits: 0.5_f64.to_bits(),
            duration_bits: 1.0_f64.to_bits(),
        }
    }

    #[test]
    fn precompile_rejects_oversized_input_pitch_intermediate_and_output_without_allocating() {
        let mut k = key(1);
        let limit = MAX_PRECOMPILE_BYTES / size_of::<f32>() / usize::from(k.channels);
        k.source_len = limit;
        k.pitch_bits = 0.0_f64.to_bits();
        check_transform_size(k).unwrap();
        for bad in [
            PrecompileKey {
                source_len: limit + 1,
                duration_bits: 0.5_f64.to_bits(),
                ..k
            },
            PrecompileKey {
                pitch_bits: (-24.0_f64).to_bits(),
                ..k
            },
            PrecompileKey {
                duration_bits: 2.0_f64.to_bits(),
                ..k
            },
            PrecompileKey {
                duration_bits: f64::MAX.to_bits(),
                ..k
            },
        ] {
            assert!(matches!(
                check_transform_size(bad),
                Err(GraphCompileError::InvalidTimelineRange)
            ));
        }
    }

    #[test]
    fn compiled_audio_cache_distinguishes_source_identity_and_refreshes_lru() {
        let mut cache = PrecompileCache::default();
        let original = Arc::new(vec![0.25_f32; 8]);
        cache.insert(key(1), Arc::clone(&original));
        cache.insert(key(2), Arc::new(vec![0.5_f32; 8]));
        assert!(Arc::ptr_eq(&cache.get(key(1)).unwrap(), &original));

        for identity in 3..=65 {
            cache.insert(key(identity), Arc::new(vec![identity as f32; 8]));
        }
        assert!(cache.values.len() <= 64);
        assert!(
            cache.get(key(1)).is_some(),
            "a cache hit promotes the entry"
        );
        assert!(
            cache.get(key(2)).is_none(),
            "least recently used entry is evicted"
        );
    }
}

/// Environment variable listing plug-in backends to treat as unavailable
/// (`clap`, `vst3`, `au`, comma separated, or `all`). Used by the degrade matrix so agents can
/// verify that a project keeps playing with every foreign backend missing.
pub const DISABLED_PLUGIN_BACKENDS_ENV: &str = "FLOAT_DISABLED_PLUGIN_BACKENDS";

/// Which foreign plug-in backends the compiler must bypass as `plugin_unavailable`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DisabledPluginBackends {
    /// Bypass CLAP effects.
    pub clap: bool,
    /// Bypass VST3 effects.
    pub vst3: bool,
    /// Bypass Audio Unit effects.
    pub au: bool,
}

impl DisabledPluginBackends {
    /// Nothing disabled.
    pub const NONE: Self = Self {
        clap: false,
        vst3: false,
        au: false,
    };

    /// Every foreign backend disabled (built-ins always stay available).
    pub const ALL: Self = Self {
        clap: true,
        vst3: true,
        au: true,
    };

    /// Parses `clap,vst3,au` / `all`; unknown names are ignored.
    pub fn parse(list: &str) -> Self {
        let mut result = Self::NONE;
        for item in list.split(',').map(|item| item.trim().to_ascii_lowercase()) {
            match item.as_str() {
                "all" => return Self::ALL,
                "clap" => result.clap = true,
                "vst3" => result.vst3 = true,
                "au" => result.au = true,
                _ => {}
            }
        }
        result
    }

    /// Reads [`DISABLED_PLUGIN_BACKENDS_ENV`].
    pub fn from_env() -> Self {
        std::env::var(DISABLED_PLUGIN_BACKENDS_ENV)
            .map(|value| Self::parse(&value))
            .unwrap_or(Self::NONE)
    }

    /// Whether effects of `backend` must be bypassed.
    pub const fn contains(&self, backend: float_core::PluginBackendKind) -> bool {
        match backend {
            float_core::PluginBackendKind::BuiltIn => false,
            float_core::PluginBackendKind::Clap => self.clap,
            float_core::PluginBackendKind::Vst3 => self.vst3,
            float_core::PluginBackendKind::Au => self.au,
        }
    }
}

/// Whether an active lane drives a parameter of one effect on `track`.
/// ADR-0090: resolves an instance's media slots into pad samples.
///
/// Returns the resolved slots and whether any assigned slot could not be
/// satisfied. A slot the map cannot satisfy — missing, or a streaming proxy that
/// could under-run under an audio callback — resolves to `None`, which leaves
/// that pad on its synthetic voice rather than failing the whole graph.
fn resolve_plugin_media(
    effect: &float_core::EffectInstance,
    media: &PlaybackMedia,
) -> (Vec<Option<float_dsp::PadSample>>, bool) {
    if effect.media_slots().is_empty() {
        return (Vec::new(), false);
    }
    let mut missing = false;
    let resolved = effect
        .media_slots()
        .iter()
        .map(|slot| {
            let id = (*slot)?;
            let buffer = media.get(&id).filter(|buffer| buffer.is_resident());
            let sample = buffer.and_then(|buffer| {
                float_dsp::PadSample::new(
                    buffer.samples().into(),
                    buffer.channels(),
                    buffer.sample_rate(),
                )
            });
            missing |= sample.is_none();
            sample
        })
        .collect();
    (resolved, missing)
}

/// Active lanes that drive parameters of one effect on `track`, in project order.
fn active_plugin_lanes(
    track: &float_core::Track,
    instance: InstanceId,
) -> impl Iterator<Item = &float_core::AutomationLane> {
    track.automation().iter().filter(move |lane| {
        lane.state() == &AutomationLaneState::Active
            && matches!(
                lane.target(),
                AutomationTarget::Plugin { instance_id, .. } if *instance_id == instance
            )
    })
}

fn has_active_plugin_automation(track: &float_core::Track, instance: InstanceId) -> bool {
    track.automation().iter().any(|lane| {
        lane.state() == &AutomationLaneState::Active
            && matches!(
                lane.target(),
                AutomationTarget::Plugin { instance_id, .. } if *instance_id == instance
            )
    })
}

impl GraphCompiler {
    /// Creates a stateless Phase 0 compiler honouring [`DISABLED_PLUGIN_BACKENDS_ENV`].
    pub fn new() -> Self {
        Self {
            precompile_cache: Arc::new(Mutex::new(PrecompileCache::default())),
            foreign_start_failures: Arc::default(),
            clap_snapshot_failures: Default::default(),
            external_clap: None,
            project_dir: None,
            staged_plugin_states: None,
            captured_state_locations: HashMap::new(),
            captured_effect_bindings: Vec::new(),
            disabled_backends: DisabledPluginBackends::from_env(),
            disabled_plugins: Default::default(),
            max_block_frames: 0,
            vst3_process_mode: float_plugin_sandbox::Vst3ProcessMode::Realtime,
            offline_rendering: false,
            offline_cancelled: None,
            profile: CompileProfile::LegacyCompatible,
        }
    }

    /// Creates a compiler that can resolve content-addressed plug-in state.
    pub fn with_project_dir(project_dir: impl Into<PathBuf>) -> Self {
        Self {
            precompile_cache: Arc::new(Mutex::new(PrecompileCache::default())),
            foreign_start_failures: Arc::default(),
            clap_snapshot_failures: Default::default(),
            external_clap: None,
            project_dir: Some(project_dir.into()),
            staged_plugin_states: None,
            captured_state_locations: HashMap::new(),
            captured_effect_bindings: Vec::new(),
            disabled_backends: DisabledPluginBackends::from_env(),
            disabled_plugins: Default::default(),
            max_block_frames: 0,
            vst3_process_mode: float_plugin_sandbox::Vst3ProcessMode::Realtime,
            offline_rendering: false,
            offline_cancelled: None,
            profile: CompileProfile::LegacyCompatible,
        }
    }

    fn known_foreign_start_failure(
        &self,
        instance: InstanceId,
        identity: &ForeignStartIdentity,
    ) -> Option<String> {
        let failures = self.foreign_start_failures.lock().ok()?;
        let failure = failures.entries.get(&instance)?;
        (failure.identity == *identity).then(|| failure.message.clone())
    }

    fn remember_foreign_start_failure(
        &self,
        instance: InstanceId,
        identity: ForeignStartIdentity,
        message: String,
    ) {
        if let Ok(mut failures) = self.foreign_start_failures.lock() {
            failures
                .entries
                .insert(instance, ForeignStartFailure { identity, message });
        }
    }

    /// Lets the next compile start these plug-ins again after a refused start.
    ///
    /// `None` forgets every refused start. A compile otherwise leaves a plug-in
    /// whose sandbox child refused to start bypassed without spawning it again.
    pub fn retry_foreign_starts(&self, instances: Option<&[InstanceId]>) {
        if let Ok(mut failures) = self.foreign_start_failures.lock() {
            match instances {
                Some(instances) => {
                    for instance in instances {
                        failures.entries.remove(instance);
                    }
                }
                None => failures.entries.clear(),
            }
        }
    }

    pub(crate) fn with_staged_plugin_states(
        mut self,
        blobs: Arc<HashMap<String, Vec<u8>>>,
    ) -> Self {
        self.staged_plugin_states = Some(blobs);
        self
    }

    pub(crate) fn project_dir(&self) -> Option<&std::path::Path> {
        self.project_dir.as_deref()
    }

    pub(crate) fn is_music_making_profile(&self) -> bool {
        self.profile == CompileProfile::SemanticMusicMaking
    }

    pub(crate) fn register_captured_state_location(
        &mut self,
        before: float_core::EffectInstance,
        after: float_core::EffectInstance,
        state_ref: float_core::StateBlobRef,
        project_dir: &std::path::Path,
        verified_bytes: Vec<u8>,
    ) {
        if matches!(
            self.profile,
            CompileProfile::SemanticSelfClap | CompileProfile::SemanticMusicMaking
        ) {
            self.captured_state_locations.insert(
                (after.id(), state_ref.hash.clone()),
                project_dir.to_path_buf(),
            );
            if before.plugin_id().backend != float_core::PluginBackendKind::Clap
                || !(before.plugin_id().id == "dev.floatdaw.self-eq"
                    || (self.profile == CompileProfile::SemanticMusicMaking
                        && before.plugin_id().id == "dev.floatdaw.self-comp"))
                || before.id() != after.id()
                || before.plugin_id() != after.plugin_id()
            {
                return;
            }
            // A verified copy of the same blob keeps earlier descriptor proofs usable
            // after Save As, even if the previous project directory disappears.
            for binding in &mut self.captured_effect_bindings {
                if binding.after.id() == after.id()
                    && binding.state_ref == state_ref
                    && binding.verified_bytes == verified_bytes
                {
                    binding.project_dir = project_dir.to_path_buf();
                }
            }
            if before != after {
                self.captured_effect_bindings.push(CapturedEffectBinding {
                    before,
                    after,
                    state_ref,
                    project_dir: project_dir.to_path_buf(),
                    verified_bytes,
                });
            }
        }
    }

    fn captured_effect_equivalent(
        &self,
        before: &float_core::EffectInstance,
        after: &float_core::EffectInstance,
    ) -> bool {
        if before == after {
            return true;
        }
        let mut reachable = vec![before];
        let mut cursor = 0;
        while cursor < reachable.len() {
            let current = reachable[cursor];
            for binding in &self.captured_effect_bindings {
                if &binding.before != current
                    || binding.after.id() != after.id()
                    || binding.after.state_ref() != Some(&binding.state_ref)
                    || !float_persist::load_plugin_state(&binding.project_dir, &binding.state_ref)
                        .is_ok_and(|bytes| bytes == binding.verified_bytes)
                {
                    continue;
                }
                if &binding.after == after {
                    return true;
                }
                if !reachable.contains(&&binding.after) {
                    reachable.push(&binding.after);
                }
            }
            cursor += 1;
        }
        false
    }

    /// Overrides the environment-derived backend bypass set (tests, degrade matrix).
    pub fn with_disabled_backends(mut self, disabled: DisabledPluginBackends) -> Self {
        self.disabled_backends = disabled;
        self
    }

    /// Restricts compilation to static Audio/Bus/Master projects with enabled built-in effects.
    /// Unsupported project features return a structured error before any processor is created.
    pub fn with_strict_supported_profile(mut self) -> Self {
        self.profile = CompileProfile::StrictSupported;
        self
    }

    /// Selects the semantic profile with at most one Audio track fader lane.
    pub fn with_semantic_track_fader_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticTrackFader;
        self
    }

    /// Selects at most one active own-fader lane per Audio track, including empty lanes.
    /// Existing graph and BufferPlan capacities apply; automation point vectors are not
    /// covered by the graph audio-payload budget. MIDI, foreign or bypassed processors,
    /// plugin-port routes, looping, and other active automation targets remain unsupported.
    pub fn with_semantic_multi_track_fader_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticMultiTrackFader;
        self
    }

    /// Selects the semantic compressor makeup automation profile.
    pub fn with_semantic_compressor_makeup_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticCompressorMakeup;
        self
    }

    /// Selects own Audio track pan, fader, and compressor makeup automation.
    pub fn with_semantic_track_pan_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticTrackPan;
        self
    }

    /// Selects Audio pan, fader, and compressor makeup, plus own Bus fader automation.
    pub fn with_semantic_bus_fader_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticBusFader;
        self
    }

    /// Selects own Audio and Bus pan and fader, plus compressor makeup automation.
    pub fn with_semantic_bus_pan_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticBusPan;
        self
    }

    /// Enables isolated external CLAP stages for the selected scan scope.
    pub fn with_external_clap(mut self, catalog: ExternalClapCatalog) -> Self {
        self.external_clap = Some(catalog);
        self
    }

    /// Selects the experimental semantic music-making profile with stock instruments.
    pub fn with_semantic_music_making_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticMusicMaking;
        self
    }

    /// Selects static built-in and self-EQ CLAP chains with zero hosted latency.
    pub fn with_semantic_self_clap_profile(mut self) -> Self {
        self.profile = CompileProfile::SemanticSelfClap;
        self
    }

    /// Sets the largest block a sandboxed plug-in processes in one call.
    ///
    /// A sandbox returns each call's audio on the following call, so this is also
    /// the transport latency of every foreign instance. It should match the audio
    /// device buffer: a render longer than this is split, and in real time the
    /// second part of such a split reaches a child that has not yet had a callback
    /// period to process the first. Values are clamped to
    /// `1..=MAX_SANDBOX_BLOCK_FRAMES`.
    pub fn with_max_block_frames(mut self, frames: usize) -> Self {
        self.max_block_frames = frames.clamp(1, float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES);
        self
    }

    /// Selects offline processing for VST3 and Audio Unit children.
    pub(crate) fn with_offline_rendering(mut self) -> Self {
        self.vst3_process_mode = float_plugin_sandbox::Vst3ProcessMode::Offline;
        self.offline_rendering = true;
        self
    }

    /// Empties the precompute cache shared by every clone of this compiler.
    #[cfg(test)]
    pub(crate) fn clear_precompile_cache_for_test(&self) {
        *self
            .precompile_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = PrecompileCache::default();
    }

    /// Whether any transformed clip is held in the shared precompute cache.
    #[cfg(test)]
    pub(crate) fn precompile_cache_is_empty_for_test(&self) -> bool {
        self.precompile_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values
            .is_empty()
    }

    /// Bind cancellation to this private offline compiler clone, not the live compiler.
    pub(crate) fn set_offline_cancellation(&mut self, cancelled: Arc<AtomicBool>) {
        self.offline_cancelled = Some(cancelled);
    }

    fn offline_stop_requested(&self) -> bool {
        self.offline_cancelled
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Acquire))
    }

    fn check_offline_cancellation(&self) -> Result<(), GraphCompileError> {
        if self.offline_stop_requested() {
            return Err(GraphCompileError::OfflineCancelled);
        }
        Ok(())
    }

    fn precompile_audio(
        &self,
        buffer: &MediaBuffer,
        key: PrecompileKey,
    ) -> Result<Arc<Vec<f32>>, GraphCompileError> {
        check_transform_size(key)?;
        if let Some(cached) = self
            .precompile_cache
            .lock()
            .ok()
            .and_then(|mut cache| cache.get(key))
        {
            return Ok(cached);
        }
        let channels = usize::from(key.channels);
        let source_start = key.source_start;
        let source_len = key.source_len;
        let pitch = f64::from_bits(key.pitch_bits);
        let factor = f64::from_bits(key.duration_bits);
        let mut source = Vec::with_capacity(source_len * channels);
        // Compilation is off the audio thread; mapped reads are safe here.
        let mapped_samples = buffer.samples();
        for (offset, frame) in (source_start..source_start.saturating_add(source_len)).enumerate() {
            if offset.is_multiple_of(4_096) {
                self.check_offline_cancellation()?;
            }
            let sample_start = frame.saturating_mul(channels);
            for channel in 0..channels {
                source.push(
                    mapped_samples
                        .get(sample_start.saturating_add(channel))
                        .copied()
                        .unwrap_or(0.0),
                );
            }
        }
        let rendered = if let Some(cancelled) = &self.offline_cancelled {
            float_dsp::pitch_shift_and_stretch_interleaved_cancellable(
                &source,
                channels,
                pitch,
                factor,
                float_dsp::WsolaQuality::High,
                || {
                    #[cfg(test)]
                    PRECOMPILE_DSP_POLL.with(|probe| {
                        if let Some(probe) = probe.borrow_mut().as_mut() {
                            probe();
                        }
                    });
                    #[cfg(test)]
                    precompile_poll_observers::notify(cancelled);
                    cancelled.load(Ordering::Acquire)
                },
            )
            .map_err(|_| GraphCompileError::OfflineCancelled)?
        } else {
            float_dsp::pitch_shift_and_stretch_interleaved(
                &source,
                channels,
                pitch,
                factor,
                float_dsp::WsolaQuality::High,
            )
        };
        let rendered = Arc::new(rendered);
        // Only a fully transformed clip reaches this point; a cancelled
        // transform returned above and left the cache untouched.
        if let Ok(mut cache) = self.precompile_cache.lock() {
            cache.insert(key, Arc::clone(&rendered));
        }
        Ok(rendered)
    }

    fn precompile_musical_loop(
        &self,
        buffer: &MediaBuffer,
        key: PrecompileKey,
        spans: &mut [MusicalSpan],
    ) -> Result<Arc<Vec<f32>>, GraphCompileError> {
        use GraphCompileError::InvalidTimelineRange as Invalid;
        // Check the entire plan before stretching even the first pass. Reuse
        // equal durations even if the shared LRU evicts them during this build.
        let channels = usize::from(key.channels);
        let mut remaining = MAX_PRECOMPILE_BYTES / size_of::<f32>() / channels;
        let mut variants = HashMap::new();
        for span in spans.iter() {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                variants.entry(span.fit_frames)
            {
                remaining = remaining.checked_sub(span.fit_frames).ok_or(Invalid)?;
                entry.insert(None);
            }
        }
        for span in spans.iter_mut() {
            self.check_offline_cancellation()?;
            let rendered = variants.get_mut(&span.fit_frames).ok_or(Invalid)?;
            if rendered.is_none() {
                let factor = span.fit_frames as f64 / key.source_len as f64;
                let samples = self.precompile_audio(
                    buffer,
                    PrecompileKey {
                        duration_bits: factor.to_bits(),
                        ..key
                    },
                )?;
                if samples.len() / channels != span.fit_frames {
                    return Err(Invalid);
                }
                *rendered = Some(samples);
            }
            span.rendered.clone_from(rendered);
        }
        spans
            .first()
            .and_then(|span| span.rendered.clone())
            .ok_or(Invalid)
    }

    /// Largest block handed to a sandboxed plug-in by graphs from this compiler.
    pub fn max_block_frames(&self) -> usize {
        if self.max_block_frames == 0 {
            float_plugin_sandbox::DEFAULT_SANDBOX_BLOCK_FRAMES
        } else {
            self.max_block_frames
        }
    }

    /// The backend bypass set in effect.
    pub const fn disabled_backends(&self) -> DisabledPluginBackends {
        self.disabled_backends
    }

    /// Sets app-level exclusions before any foreign code is instantiated.
    pub fn with_disabled_plugins(mut self, ids: impl IntoIterator<Item = String>) -> Self {
        self.disabled_plugins = ids.into_iter().collect();
        self
    }

    /// Resolves every clip placement and embeds media `Arc` references into the graph.
    ///
    /// Every built-in processor is created from scratch. Use
    /// [`Self::compile_reusing`] when the result replaces a graph that is
    /// currently being rendered.
    pub fn compile(
        &self,
        project: &Project,
        media: &PlaybackMedia,
        generation: u64,
    ) -> Result<CompiledGraph, GraphCompileError> {
        self.compile_reusing(project, media, generation, &BuiltinProcessorPool::default())
    }

    fn plugin_state(
        &self,
        effect: &float_core::EffectInstance,
    ) -> Result<Option<Vec<u8>>, GraphCompileWarning> {
        let Some(state_ref) = effect.state_ref() else {
            return Ok(None);
        };
        if let Some(bytes) = self
            .staged_plugin_states
            .as_ref()
            .and_then(|blobs| blobs.get(&state_ref.hash))
        {
            return Ok(Some(bytes.clone()));
        }
        let captured_dir = self
            .tracks_captured_state_locations()
            .then(|| {
                self.captured_state_locations
                    .get(&(effect.id(), state_ref.hash.clone()))
            })
            .flatten();
        let failed = || GraphCompileWarning {
            code: "plugin_state_load_failed",
            instance_id: effect.id(),
        };
        let project_dir = captured_dir
            .or(self.project_dir.as_ref())
            .ok_or_else(failed)?;
        float_persist::load_plugin_state(project_dir, state_ref)
            .map(Some)
            .map_err(|_| failed())
    }

    pub(crate) fn tracks_captured_state_locations(&self) -> bool {
        matches!(
            self.profile,
            CompileProfile::SemanticSelfClap | CompileProfile::SemanticMusicMaking
        )
    }

    pub(crate) fn is_semantic_self_clap_profile(&self) -> bool {
        self.profile == CompileProfile::SemanticSelfClap
    }

    pub(crate) fn validate_self_clap_rebuild(
        &self,
        before: &Project,
        after: &Project,
    ) -> Result<(), GraphCompileError> {
        if !self.is_semantic_self_clap_profile() {
            return Ok(());
        }
        self.validate_compile_profile(after)?;
        if before.meta().sample_rate() != after.meta().sample_rate()
            || before.meta().tempo_map() != after.meta().tempo_map()
            || before.loop_region() != after.loop_region()
        {
            return Err(GraphCompileError::UnsupportedProfile {
                feature: "self-CLAP timing change",
                reason: "sample rate, tempo map and loop must remain unchanged",
            });
        }
        let owns_self_eq = |track: &&float_core::Track| {
            track.chain().iter().any(|effect| {
                effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                    && effect.plugin_id().id == "dev.floatdaw.self-eq"
            })
        };
        let old = before
            .tracks()
            .iter()
            .filter(owns_self_eq)
            .collect::<Vec<_>>();
        let new = after
            .tracks()
            .iter()
            .filter(owns_self_eq)
            .collect::<Vec<_>>();
        if old.len() != new.len()
            || old.iter().any(|track| {
                !new.iter().any(|candidate| {
                    candidate.id() == track.id()
                        && candidate.kind() == track.kind()
                        && candidate.chain() == track.chain()
                })
            })
        {
            return Err(GraphCompileError::UnsupportedProfile {
                feature: "self-CLAP program change",
                reason: "self-EQ track identity, kind and ordered effect descriptors must remain unchanged",
            });
        }
        Ok(())
    }

    pub(crate) fn validate_music_loop_edit(
        &self,
        project: &Project,
    ) -> Result<(), GraphCompileError> {
        if matches!(
            self.profile,
            CompileProfile::SemanticTrackFader
                | CompileProfile::SemanticMultiTrackFader
                | CompileProfile::SemanticMusicMaking
        ) {
            self.validate_compile_profile(project)?;
        }
        Ok(())
    }

    fn validate_compile_profile(&self, project: &Project) -> Result<(), GraphCompileError> {
        if self.profile != CompileProfile::LegacyCompatible {
            let mut active_lane_seen = false;
            if matches!(
                self.profile,
                CompileProfile::SemanticTrackFader
                    | CompileProfile::SemanticMultiTrackFader
                    | CompileProfile::SemanticSelfClap
                    | CompileProfile::SemanticMusicMaking
            ) && project.loop_region().enabled()
                && !(self.profile == CompileProfile::SemanticMusicMaking
                    && project.mixer().master_track().is_some_and(|master| {
                        project.tracks().iter().filter(|track| track.kind() == TrackKind::Master).count() == 1
                            && project.track(master).is_some_and(|track| track.kind() == TrackKind::Master)
                    })
                    // MIDI sources use the same retained transport map as Audio;
                    // built-in instruments reset/chase on a source-time wrap.
                    && project.tracks().iter().any(|track| matches!(track.kind(), TrackKind::Audio | TrackKind::Midi))
                    && project.tracks().iter().all(|track| {
                        matches!(track.kind(), TrackKind::Audio | TrackKind::Midi | TrackKind::Bus | TrackKind::Master)
                            // Native VST3/AU stages publish one packet per host
                            // callback; a wrap splits only content intervals.
                            // Retained CLAP chains keep their loop refusal. A CLAP
                            // descriptor that Legacy never hosts (unknown ID,
                            // bypassed, or in a mixed chain) compiles to no
                            // processor in either profile, so it cannot observe
                            // a wrap.
                            && track.chain().iter().all(|effect| {
                                matches!(
                                    effect.plugin_id().backend,
                                    float_core::PluginBackendKind::BuiltIn
                                        | float_core::PluginBackendKind::Vst3
                                        | float_core::PluginBackendKind::Au
                                ) || legacy_clap_effect_degrades(track, effect)
                            })
                            && track.automation().iter().all(|lane| {
                                lane.state() != &AutomationLaneState::Active
                                    || matches!(lane.target(), AutomationTarget::TrackFader { track: target } | AutomationTarget::TrackPan { track: target } if *target == track.id() )
                                    || matches!(lane.target(), AutomationTarget::Plugin { plugin_id, param_id, .. } if plugin_id.backend == float_core::PluginBackendKind::BuiltIn && music_builtin_automation_parameter_is_safe(&plugin_id.id, param_id))
                                    // Structural admission only. The normal native
                                    // catalog/domain and static-latency validation
                                    // below still qualifies each materialized lane.
                                    || matches!(lane.target(), AutomationTarget::Plugin { plugin_id, .. } if matches!(plugin_id.backend, float_core::PluginBackendKind::Vst3 | float_core::PluginBackendKind::Au))
                                    // A lane on a CLAP descriptor that never
                                    // instantiates is dropped by both profiles.
                                    || music_plugin_lane_targets_degraded_clap(track, lane.target())
                            })
                            // Looped Audio clips are a pure function of the
                            // transport-mapped source sample (relative % source
                            // length), exactly as unlooped clips and Legacy.
                    }))
            {
                return Err(GraphCompileError::UnsupportedProfile {
                    feature: "loop",
                    reason: "loop requires the Music profile with built-in, VST3, AU or non-retained CLAP processors, Audio or MIDI sources and qualified parameter or own-fader/pan automation",
                });
            }
            let mut plugin_targets = std::collections::HashSet::new();
            for track in project.tracks() {
                let mut track_active_lane_seen = false;
                let mut track_pan_lane_seen = false;
                if track.kind() == TrackKind::Midi
                    && self.profile != CompileProfile::SemanticMusicMaking
                {
                    return Err(GraphCompileError::UnsupportedProfile {
                        feature: "MIDI track",
                        reason: "the static profile supports Audio, Bus, and Master tracks",
                    });
                }
                if self.profile == CompileProfile::SemanticSelfClap
                    && track.clips().iter().any(|clip| {
                        matches!(&clip.content, float_core::ClipContent::Audio(audio) if audio.looped)
                    })
                {
                    return Err(GraphCompileError::UnsupportedProfile {
                        feature: "looped clip",
                        reason: "looped audio is not qualified for the self-CLAP profile",
                    });
                }
                for effect in track.chain() {
                    // Legacy never instantiates a bypassed CLAP descriptor: it is
                    // an exact passthrough, which Music lowers identically.
                    if !effect.enabled()
                        && !(self.profile == CompileProfile::SemanticMusicMaking
                            && matches!(
                                effect.plugin_id().backend,
                                float_core::PluginBackendKind::BuiltIn
                                    | float_core::PluginBackendKind::Vst3
                                    | float_core::PluginBackendKind::Au
                                    | float_core::PluginBackendKind::Clap
                            ))
                    {
                        return Err(GraphCompileError::UnsupportedProfile {
                            feature: "bypassed processor",
                            reason: if self.profile == CompileProfile::SemanticMusicMaking {
                                "Music bypass requires a built-in processor or a qualified stereo foreign effect"
                            } else {
                                "every processor must be enabled in the static profile"
                            },
                        });
                    }
                    if effect.plugin_id().backend != float_core::PluginBackendKind::BuiltIn
                        && !(self.profile == CompileProfile::SemanticMusicMaking
                            && matches!(
                                effect.plugin_id().backend,
                                float_core::PluginBackendKind::Vst3
                                    | float_core::PluginBackendKind::Au
                            ))
                        // Every CLAP descriptor is admitted in Music. Hosted kinds
                        // form the retained chain; any other descriptor degrades
                        // with the same warning and passthrough as Legacy.
                        && !(self.profile == CompileProfile::SemanticMusicMaking
                            && effect.plugin_id().backend == float_core::PluginBackendKind::Clap)
                        && !(self.profile == CompileProfile::SemanticSelfClap
                            && effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                            && effect.plugin_id().id == "dev.floatdaw.self-eq")
                    {
                        return Err(GraphCompileError::UnsupportedProfile {
                            feature: "foreign processor",
                            reason: "foreign capability mappings are not qualified",
                        });
                    }
                    if self.profile == CompileProfile::SemanticMusicMaking
                        && effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                        && !legacy_clap_effect_degrades(track, effect)
                        && effect.params().iter().any(|(name, value)| {
                            let parameters =
                                match HostedProcessorKind::from_plugin_id(&effect.plugin_id().id) {
                                    Some(HostedProcessorKind::Eq) => float_dsp::EQ_PARAMETERS,
                                    Some(HostedProcessorKind::Compressor) => {
                                        float_dsp::COMPRESSOR_PARAMETERS
                                    }
                                    None => return true,
                                };
                            !parameters.iter().any(|p| {
                                p.id == name && value.is_finite() && (p.min..=p.max).contains(value)
                            })
                        })
                    {
                        return Err(GraphCompileError::UnsupportedProfile {
                            feature: "Music CLAP parameter",
                            reason: "retained self-CLAP values must match the native parameter domains",
                        });
                    }
                    if self.profile == CompileProfile::SemanticSelfClap
                        && effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                        && effect.params().iter().any(|(name, value)| {
                            !float_dsp::EQ_PARAMETERS.iter().any(|parameter| {
                                parameter.id == name
                                    && value.is_finite()
                                    && (parameter.min..=parameter.max).contains(value)
                            })
                        })
                    {
                        return Err(GraphCompileError::UnsupportedProfile {
                            feature: "self-CLAP parameter",
                            reason: "self-EQ parameters must have valid IDs and values",
                        });
                    }
                }
                if self.profile == CompileProfile::SemanticSelfClap
                    && track.chain().iter().any(|effect| {
                        effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                    })
                    && track.chain().iter().any(|effect| {
                        effect.plugin_id().backend != float_core::PluginBackendKind::Clap
                    })
                {
                    return Err(GraphCompileError::UnsupportedProfile {
                        feature: "mixed backend chain",
                        reason: "self-EQ chains cannot contain other backends",
                    });
                }
                for lane in track
                    .automation()
                    .iter()
                    .filter(|lane| lane.state() == &AutomationLaneState::Active)
                {
                    if matches!(
                        self.profile,
                        CompileProfile::StrictSupported | CompileProfile::SemanticSelfClap
                    ) {
                        return Err(GraphCompileError::UnsupportedProfile {
                            feature: "active automation",
                            reason: "the static profile requires automation changes to rebuild",
                        });
                    }
                    if matches!(
                        self.profile,
                        CompileProfile::SemanticCompressorMakeup
                            | CompileProfile::SemanticTrackPan
                            | CompileProfile::SemanticBusFader
                            | CompileProfile::SemanticBusPan
                            | CompileProfile::SemanticMusicMaking
                    ) {
                        let valid = match lane.target() {
                            AutomationTarget::TrackFader { track: target } => {
                                let valid = ((track.kind() == TrackKind::Audio
                                    || (self.profile == CompileProfile::SemanticMusicMaking
                                        && matches!(
                                            track.kind(),
                                            TrackKind::Midi | TrackKind::Master
                                        )))
                                    || (matches!(
                                        self.profile,
                                        CompileProfile::SemanticBusFader
                                            | CompileProfile::SemanticBusPan
                                            | CompileProfile::SemanticMusicMaking
                                    ) && track.kind() == TrackKind::Bus))
                                    && *target == track.id()
                                    && !track_active_lane_seen;
                                track_active_lane_seen = true;
                                valid
                            }
                            AutomationTarget::Plugin { .. }
                                if self.profile == CompileProfile::SemanticMusicMaking
                                    && music_plugin_lane_targets_degraded_clap(
                                        track,
                                        lane.target(),
                                    ) =>
                            {
                                // Legacy compiles no lane for a processor that never
                                // instantiates; Music drops it identically.
                                true
                            }
                            AutomationTarget::Plugin {
                                instance_id,
                                stable_slot_id,
                                plugin_id,
                                param_id,
                            } => {
                                let effect = track.chain().iter().find(|effect| {
                                    effect.id() == *instance_id
                                        && effect.stable_slot_id() == stable_slot_id
                                        && effect.plugin_id() == plugin_id
                                });
                                let metadata = music_fixed_parameter_bounds(plugin_id, param_id)
                                    .or_else(|| {
                                        if self.profile != CompileProfile::SemanticMusicMaking {
                                            return None;
                                        }
                                        let raw = match plugin_id.backend {
                                            float_core::PluginBackendKind::Vst3 => {
                                                param_id.strip_prefix("vst3:").unwrap_or(param_id)
                                            }
                                            float_core::PluginBackendKind::Au => {
                                                param_id.strip_prefix("au:").unwrap_or(param_id)
                                            }
                                            _ => return None,
                                        };
                                        raw.parse::<u32>().ok()?;
                                        // Check both native domains against the child catalog below.
                                        Some((-f64::MAX, f64::MAX))
                                    });
                                effect.is_some()
                                    && (if self.profile == CompileProfile::SemanticMusicMaking {
                                        metadata.is_some()
                                    } else {
                                        plugin_id.backend == float_core::PluginBackendKind::BuiltIn
                                            && track.kind() == TrackKind::Audio
                                            && plugin_id.id == "float.comp"
                                            && param_id == "makeup_gain_db"
                                    })
                                    && metadata.is_some_and(|(min, max)| {
                                        lane.points().iter().all(|point| {
                                            point.value.is_finite()
                                                && (min..=max).contains(&point.value)
                                        })
                                    })
                                    && plugin_targets.insert((
                                        *instance_id,
                                        match plugin_id.backend {
                                            float_core::PluginBackendKind::Vst3 => param_id
                                                .strip_prefix("vst3:")
                                                .unwrap_or(param_id)
                                                .to_owned(),
                                            float_core::PluginBackendKind::Au => param_id
                                                .strip_prefix("au:")
                                                .unwrap_or(param_id)
                                                .to_owned(),
                                            _ => param_id.clone(),
                                        },
                                    ))
                            }
                            AutomationTarget::TrackPan { track: target } => {
                                let valid = matches!(
                                    self.profile,
                                    CompileProfile::SemanticTrackPan
                                        | CompileProfile::SemanticBusFader
                                        | CompileProfile::SemanticBusPan
                                        | CompileProfile::SemanticMusicMaking
                                ) && ((track.kind() == TrackKind::Audio
                                    || (self.profile == CompileProfile::SemanticMusicMaking
                                        && matches!(
                                            track.kind(),
                                            TrackKind::Midi | TrackKind::Master
                                        )))
                                    || (matches!(
                                        self.profile,
                                        CompileProfile::SemanticBusPan
                                            | CompileProfile::SemanticMusicMaking
                                    ) && track.kind() == TrackKind::Bus))
                                    && *target == track.id()
                                    && !track_pan_lane_seen
                                    && lane
                                        .points()
                                        .iter()
                                        .all(|point| float_core::Pan::new(point.value).is_ok());
                                track_pan_lane_seen = true;
                                valid
                            }
                        };
                        if !valid {
                            return Err(GraphCompileError::UnsupportedProfile {
                                feature: "active automation",
                                reason: if self.profile == CompileProfile::SemanticMusicMaking {
                                    "Music requires unique own-mix lanes or exact latency-safe BuiltIn parameter lanes with catalog values; native/vendor automation is not qualified"
                                } else if self.profile == CompileProfile::SemanticBusPan {
                                    "only unique own-Audio and own-Bus pan and fader, and exact built-in compressor makeup lanes are supported"
                                } else if self.profile == CompileProfile::SemanticBusFader {
                                    "only unique own-Audio pan and fader, own-Bus fader, and exact built-in compressor makeup lanes are supported"
                                } else if self.profile == CompileProfile::SemanticTrackPan {
                                    "only unique own-pan, own-fader and exact built-in compressor makeup lanes are supported"
                                } else {
                                    "only unique own-fader and exact built-in compressor makeup lanes are supported"
                                },
                            });
                        }
                        continue;
                    }
                    if self.profile == CompileProfile::SemanticMultiTrackFader
                        && track_active_lane_seen
                    {
                        return Err(GraphCompileError::UnsupportedProfile {
                            feature: "active automation",
                            reason: "at most one active own-fader lane per Audio track is supported",
                        });
                    }
                    if (self.profile == CompileProfile::SemanticTrackFader && active_lane_seen)
                        || track.kind() != TrackKind::Audio
                        || !matches!(lane.target(), AutomationTarget::TrackFader { track: target } if *target == track.id())
                    {
                        return Err(GraphCompileError::UnsupportedProfile {
                            feature: "active automation",
                            reason: "only one Audio track's own fader lane is supported",
                        });
                    }
                    active_lane_seen = true;
                    track_active_lane_seen = true;
                }
                if self.profile == CompileProfile::SemanticMusicMaking
                    && track.chain().iter().any(|effect| {
                        matches!(
                            effect.plugin_id().backend,
                            float_core::PluginBackendKind::Vst3 | float_core::PluginBackendKind::Au
                        ) && plugin_targets
                            .iter()
                            .filter(|(instance, _)| *instance == effect.id())
                            .count()
                            > MAX_MUSIC_NATIVE_LANES_PER_INSTANCE
                    })
                {
                    return Err(GraphCompileError::UnsupportedProfile {
                        feature: "active automation",
                        reason: "Music feeds at most 32 native automation lanes per VST3/AU instance within its per-block event budget",
                    });
                }
            }
            // Music compiles plugin port routes through the same staged route
            // taps as Legacy and adopts Legacy's route-aware delay plan.
            if self.profile != CompileProfile::SemanticMusicMaking
                && project
                    .mixer()
                    .sends()
                    .iter()
                    .any(|send| send.source_output.is_some() || send.destination_input.is_some())
            {
                return Err(GraphCompileError::UnsupportedProfile {
                    feature: "plugin port route",
                    reason: "only ordinary track sends are supported",
                });
            }
        }
        Ok(())
    }

    /// Compiles a graph that adopts still-matching built-in processors from `pool`.
    ///
    /// This is what keeps a reverb tail alive across a structural edit. Only pass a
    /// pool taken from the graph this compile will replace: the adopted processors
    /// are the live ones, so applying parameters to them is immediately audible, and
    /// a proposal that may never commit must not do that.
    pub fn compile_reusing(
        &self,
        project: &Project,
        media: &PlaybackMedia,
        generation: u64,
        pool: &BuiltinProcessorPool,
    ) -> Result<CompiledGraph, GraphCompileError> {
        self.check_offline_cancellation()?;
        self.validate_compile_profile(project)?;
        let block_frames = self.max_block_frames();
        let compiled_track_count = project
            .tracks()
            .iter()
            .filter(|track| {
                matches!(
                    track.kind(),
                    TrackKind::Audio | TrackKind::Midi | TrackKind::Bus | TrackKind::Master
                )
            })
            .count();
        BufferPlan::preflight_minimum(compiled_track_count, block_frames)?;
        let route_payload_reserved = preflight_route_payload(project, block_frames)?;
        // Construct once on the control-side compile path, preserving ordered first membership.
        let solo_plan = SoloPlan::new(project);
        let mut tracks = Vec::new();
        let mut warnings = Vec::new();
        let mut skipped_lanes = Vec::new();
        // Pin one resolver decision across preload, adoption and compilation.
        let mut clap_binaries = HashMap::new();
        if let Some(catalog) = &self.external_clap {
            for effect in project.tracks().iter().flat_map(|t| t.chain()) {
                let id = effect.plugin_id();
                if id.backend == float_core::PluginBackendKind::Clap
                    && let Some(bundle) = catalog.resolve(&id.id).and_then(|d| d.bundle_path)
                {
                    let modified = std::fs::metadata(&bundle).and_then(|m| m.modified()).ok();
                    clap_binaries.insert(effect.id(), (bundle, modified));
                }
            }
        }
        let mut preloaded =
            preload_foreign_processors(self, project, pool, block_frames, &clap_binaries);
        self.check_offline_cancellation()?;
        let mut staged_payload_reserved = 0usize;
        for track in project.tracks().iter().filter(|track| {
            matches!(
                track.kind(),
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus | TrackKind::Master
            )
        }) {
            let mut processors = Vec::new();
            // Automated built-ins kept live with the lane values their live graph accepted.
            let mut kept_automated: Vec<(InstanceId, &AcceptedLanes)> = Vec::new();
            let enabled_effects = track
                .chain()
                .iter()
                .filter(|effect| effect.enabled())
                .collect::<Vec<_>>();
            let clap_only = !enabled_effects.is_empty()
                && enabled_effects.iter().all(|effect| {
                    effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                })
                && !track
                    .chain()
                    .iter()
                    .any(|e| clap_binaries.contains_key(&e.id()));
            let mut hosted_specs = Vec::new();
            let mut hosted_processors = Vec::new();
            for effect in track.chain().iter() {
                self.check_offline_cancellation()?;
                if let Some(warning) = pool.offline_start_failures.get(&effect.id()) {
                    warnings.push(warning.clone());
                    continue;
                }
                if !effect.enabled()
                    && (clap_only
                        || is_retained_self_clap(effect.plugin_id())
                        || (self.external_clap.is_none()
                            && effect.plugin_id().backend == float_core::PluginBackendKind::Clap))
                {
                    // Legacy CLAP chains are rebuilt when enabled. A clap-only
                    // track replaces `processors` below, so bypassed built-ins in
                    // that chain would otherwise be constructed and discarded.
                    continue;
                }
                let (preloaded_chain, au_restore) = match preloaded.remove(&effect.id()) {
                    Some(Ok(processor)) => (Some(Ok(processor.chain)), processor.au_restore),
                    Some(Err(error)) => (Some(Err(error)), AuRestore::Pending),
                    None => (None, AuRestore::Pending),
                };
                // Document errors precede mode warnings. A child refusal is
                // reported after mode negotiation and must never trigger a retry.
                let (state, au_restore) = match au_restore {
                    AuRestore::Attempted(result) => (None, Some(result)),
                    AuRestore::MissingDocument(warning) => {
                        warnings.push(warning);
                        continue;
                    }
                    AuRestore::Pending => match self.plugin_state(effect) {
                        Ok(state) => (state, None),
                        Err(warning) => {
                            warnings.push(warning);
                            continue;
                        }
                    },
                };
                let backend_key = match effect.plugin_id().backend {
                    float_core::PluginBackendKind::BuiltIn => "builtin",
                    float_core::PluginBackendKind::Clap => "clap",
                    float_core::PluginBackendKind::Vst3 => "vst3",
                    float_core::PluginBackendKind::Au => "au",
                };
                if self.disabled_backends.contains(effect.plugin_id().backend)
                    || self
                        .disabled_plugins
                        .contains(&format!("{backend_key}:{}", effect.plugin_id().id))
                {
                    // Degrade exactly like a missing SDK/bundle: bypass and surface health.
                    warnings.push(GraphCompileWarning {
                        code: "plugin_unavailable",
                        instance_id: effect.id(),
                    });
                    continue;
                }
                if let Some((chain, timeline_midi_ledger)) = pool.adopt_foreign(
                    effect,
                    project.meta().sample_rate(),
                    block_frames,
                    clap_binaries.get(&effect.id()),
                    self.offline_rendering,
                ) {
                    if self.profile == CompileProfile::SemanticMusicMaking {
                        match effect.plugin_id().backend {
                            float_core::PluginBackendKind::Vst3 => {
                                validate_music_vst3_chain(&chain, track.kind())?
                            }
                            float_core::PluginBackendKind::Au => {
                                validate_music_au_chain(&chain, track.kind())?
                            }
                            float_core::PluginBackendKind::Clap => {
                                validate_external_clap_chain(&chain, track.kind())?
                            }
                            _ => {}
                        }
                    }
                    if self.offline_rendering {
                        // This pool belongs to the serialized offline renderer.
                        // A reused child follows this pass, not the one that started it.
                        chain.set_offline_cancellation(self.offline_cancelled.clone());
                        if effect.plugin_id().backend == float_core::PluginBackendKind::Au {
                            warnings.extend(au_offline_mode_warning(effect.id(), &chain));
                        }
                    }
                    processors.push(CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypass_delay: None,
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: AtomicU32::new(sandbox_latency(&chain, block_frames)),
                        processor: CompiledProcessorKind::SandboxGain(chain),
                        timeline_midi_ledger: Some(timeline_midi_ledger),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    });
                    continue;
                }
                if effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                    && !is_retained_self_clap(effect.plugin_id())
                {
                    if self.external_clap.is_none() && !clap_only {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_mixed_backend_chain_unsupported",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    // No fallback spawn: missing, excluded and refused targets must
                    // never be retried here or sent to the self-CLAP loader.
                    let Some(Ok(mut chain)) = preloaded_chain else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    };
                    validate_external_clap_chain(&chain, track.kind())?;
                    // Only private, newly spawned children reach this branch. In particular
                    // there are no pending controls from the previous tenant to replay.
                    if let Some(bytes) = state.as_deref()
                        && !restore_external_clap(&chain, bytes, block_frames)
                    {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    chain.set_reflected_state(effect.state_ref().map(|state| state.hash.clone()));
                    let id = &effect.plugin_id().id;
                    if !self.offline_rendering
                        && self
                            .clap_snapshot_failures
                            .lock()
                            .is_ok_and(|ids| !ids.contains(id))
                        && chain.snapshot_clap_initial_values(
                            effect.state_ref().map(|v| v.hash.clone()),
                        )
                    {
                        // A hung or crashed vendor get_value is fatal to this private
                        // tenant. Skip the optional command for this ID for the session.
                        if let Ok(mut ids) = self.clap_snapshot_failures.lock() {
                            ids.insert(id.clone());
                        }
                        drop(chain);
                        let replacement = SandboxGainChain::new_clap_with_offline_stop(
                            &clap_binaries[&effect.id()].0,
                            id,
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                ..Default::default()
                            },
                            None,
                        );
                        let Ok(replacement) = replacement else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_instantiate_failed",
                                instance_id: effect.id(),
                            });
                            continue;
                        };
                        chain = Arc::new(replacement);
                        validate_external_clap_chain(&chain, track.kind())?;
                        if let Some(bytes) = state.as_deref()
                            && !restore_external_clap(&chain, bytes, block_frames)
                        {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_state_load_failed",
                                instance_id: effect.id(),
                            });
                            continue;
                        }
                        chain.set_reflected_state(effect.state_ref().map(|v| v.hash.clone()));
                    }
                    // Private candidate only. Never write an adopted tenant before commit.
                    if !restore_plain_overrides(&chain, effect) {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    processors.push(CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypass_delay: None,
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: AtomicU32::new(sandbox_latency(&chain, block_frames)),
                        processor: CompiledProcessorKind::SandboxGain(chain),
                        timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    });
                    continue;
                }
                if is_retained_self_clap(effect.plugin_id()) {
                    if !clap_only {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_mixed_backend_chain_unsupported",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    let Some(kind) = HostedProcessorKind::from_plugin_id(&effect.plugin_id().id)
                    else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    };
                    let mut initial_parameters = Vec::with_capacity(effect.params().len());
                    let mut invalid_parameter = false;
                    for (parameter, value) in effect.params() {
                        let Some(parameter_id) = kind.parameter_id(parameter) else {
                            invalid_parameter = true;
                            break;
                        };
                        initial_parameters.push((parameter_id, *value));
                    }
                    if invalid_parameter {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    let chain_index = hosted_specs.len();
                    hosted_specs.push(RetainedClapSpec {
                        plugin_id: effect.plugin_id().id.clone(),
                        state,
                        initial_parameters,
                    });
                    hosted_processors.push(CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypass_delay: None,
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: std::sync::atomic::AtomicU32::new(0),
                        processor: CompiledProcessorKind::Hosted { chain_index, kind },
                        timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    });
                    continue;
                }
                if effect.plugin_id().backend == float_core::PluginBackendKind::Vst3 {
                    if effect.plugin_id().id == "dev.floatdaw.sandbox-gain" {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_unavailable",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    if effect.plugin_id().id != "dev.floatdaw.sandbox-gain-test"
                        && effect.plugin_id().id != "dev.floatdaw.sandbox-quiescence-test"
                        && effect.plugin_id().id != CONTEXT_GAIN_TEST_PLUGIN_ID
                        && effect.plugin_id().id != RESET_TEST_PLUGIN_ID
                        && effect.plugin_id().id != MULTIBUS_TEST_PLUGIN_ID
                    {
                        // Any scanned VST3 resolves here: a class id or bundle
                        // stem recorded by the scanner, or a bundle path from an
                        // older project. Only the deterministic test tenant below
                        // is special-cased. An identifier that resolves to
                        // nothing degrades exactly like a missing SDK.
                        let Some(target) =
                            float_plugin::resolve_vst3_target(&effect.plugin_id().id)
                        else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_unavailable",
                                instance_id: effect.id(),
                            });
                            continue;
                        };
                        let chain = preloaded_chain.unwrap_or_else(|| {
                            SandboxGainChain::new_vst3_with_offline_stop(
                                &target.bundle,
                                target.class_id.as_deref(),
                                float_plugin_sandbox::SandboxPrepareOptions {
                                    sample_rate: f64::from(project.meta().sample_rate()),
                                    max_block_frames:
                                        float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                    vst3_process_mode: self.vst3_process_mode,
                                    offline_rendering: self.offline_rendering,
                                    ..Default::default()
                                },
                                self.offline_cancelled.clone(),
                            )
                            .map(Arc::new)
                            .map_err(|error| error.to_string())
                        });
                        let Ok(chain) = chain else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_instantiate_failed",
                                instance_id: effect.id(),
                            });
                            continue;
                        };
                        if self.profile == CompileProfile::SemanticMusicMaking {
                            validate_music_vst3_chain(&chain, track.kind())?;
                        }
                        let reflected = effect.state_ref().map(|state_ref| state_ref.hash.clone());
                        if let Some(state) = state.as_deref() {
                            match chain.load_state_detailed(state) {
                                Ok(float_plugin_sandbox::PluginStateRestoreOutcome::Complete) => {}
                                Ok(float_plugin_sandbox::PluginStateRestoreOutcome::ControllerStateRejected) => {
                                    warnings.push(GraphCompileWarning {
                                        code: "plugin_controller_state_restore_failed",
                                        instance_id: effect.id(),
                                    });
                                }
                                Err(_) => {
                                    warnings.push(GraphCompileWarning {
                                        code: "plugin_state_load_failed",
                                        instance_id: effect.id(),
                                    });
                                    continue;
                                }
                            }
                        }
                        chain.set_reflected_state(reflected);
                        let processor = CompiledProcessor {
                            instance_id: effect.id(),
                            plugin_id: effect.plugin_id().id.clone(),
                            bypass_delay: None,
                            bypassed: AtomicBool::new(!effect.enabled()),
                            latency_samples: std::sync::atomic::AtomicU32::new(sandbox_latency(
                                &chain,
                                block_frames,
                            )),
                            processor: CompiledProcessorKind::SandboxGain(chain),
                            timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                            meter: None,
                            previewed: AtomicBool::new(false),
                        };
                        let mut valid = true;
                        for (parameter, value) in effect.params() {
                            if !processor.set_parameter_rt(None, parameter, *value, 0) {
                                valid = false;
                                break;
                            }
                        }
                        if valid {
                            processors.push(processor);
                        } else {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_parameter_invalid",
                                instance_id: effect.id(),
                            });
                        }
                        continue;
                    }
                    let chain = if effect.plugin_id().id == MULTIBUS_TEST_PLUGIN_ID {
                        // The deterministic multi-bus tenant has no in-process
                        // fallback: a silently local stand-in would prove nothing
                        // about bus transport.
                        match SandboxGainChain::new_multibus_test(
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                ..Default::default()
                            },
                        ) {
                            Ok(chain) => chain,
                            Err(_) => {
                                warnings.push(GraphCompileWarning {
                                    code: "plugin_unavailable",
                                    instance_id: effect.id(),
                                });
                                continue;
                            }
                        }
                    } else if effect.plugin_id().id == "dev.floatdaw.sandbox-quiescence-test" {
                        let chain = match (
                            std::env::var_os("FLOAT_PLUGIN_HOST"),
                            SandboxGainChain::take_quiescence_test_gate_path_for_test(),
                        ) {
                            (Some(host), Some(gate)) => {
                                SandboxGainChain::spawn_quiescence_test_tenant_at_path(
                                    PathBuf::from(host),
                                    gate,
                                )
                            }
                            _ => Err(float_plugin_sandbox::SandboxError::Unhealthy),
                        };
                        match chain {
                            Ok(chain) => chain,
                            Err(_) => {
                                warnings.push(GraphCompileWarning {
                                    code: "plugin_unavailable",
                                    instance_id: effect.id(),
                                });
                                continue;
                            }
                        }
                    } else if matches!(
                        effect.plugin_id().id.as_str(),
                        CONTEXT_GAIN_TEST_PLUGIN_ID | RESET_TEST_PLUGIN_ID
                    ) {
                        let tenant = if effect.plugin_id().id == RESET_TEST_PLUGIN_ID {
                            "builtin-test:dev.floatdaw.sandbox-reset"
                        } else {
                            "builtin-test:dev.floatdaw.sandbox-context-gain"
                        };
                        let chain = match std::env::var_os("FLOAT_PLUGIN_HOST") {
                            Some(host) => {
                                SandboxGainChain::spawn_tenant(PathBuf::from(host), tenant, 0)
                            }
                            None => Err(float_plugin_sandbox::SandboxError::Unhealthy),
                        };
                        match chain {
                            Ok(chain) => chain,
                            Err(_) => {
                                warnings.push(GraphCompileWarning {
                                    code: "plugin_unavailable",
                                    instance_id: effect.id(),
                                });
                                continue;
                            }
                        }
                    } else {
                        SandboxGainChain::new_with_options(
                            effect.latency_samples(),
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                ..Default::default()
                            },
                        )
                    };
                    if let Some(state) = state.as_deref()
                        && chain.load_state(state).is_err()
                    {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    chain.set_reflected_state(
                        effect.state_ref().map(|state_ref| state_ref.hash.clone()),
                    );
                    let processor = CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypass_delay: None,
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: std::sync::atomic::AtomicU32::new(
                            effect.latency_samples().saturating_add(block_frames as u32),
                        ),
                        processor: CompiledProcessorKind::SandboxGain(Arc::new(chain)),
                        timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    };
                    let mut valid = true;
                    for (parameter, value) in effect.params() {
                        if !processor.set_parameter_rt(None, parameter, *value, 0) {
                            valid = false;
                            break;
                        }
                    }
                    if valid {
                        processors.push(processor);
                    } else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                    }
                    continue;
                }
                if effect.plugin_id().backend == float_core::PluginBackendKind::Au {
                    let chain = preloaded_chain.unwrap_or_else(|| {
                        SandboxGainChain::new_au_with_offline_stop(
                            &effect.plugin_id().id,
                            float_plugin_sandbox::SandboxPrepareOptions {
                                sample_rate: f64::from(project.meta().sample_rate()),
                                max_block_frames: float_plugin_sandbox::MAX_SANDBOX_BLOCK_FRAMES,
                                offline_rendering: self.offline_rendering,
                                ..Default::default()
                            },
                            self.offline_cancelled.clone(),
                        )
                        .map(Arc::new)
                        .map_err(|error| error.to_string())
                    });
                    let Ok(chain) = chain else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    };
                    if self.profile == CompileProfile::SemanticMusicMaking {
                        validate_music_au_chain(&chain, track.kind())?;
                    }
                    if self.offline_rendering {
                        warnings.extend(au_offline_mode_warning(effect.id(), &chain));
                    }
                    let restore = au_restore
                        .unwrap_or_else(|| restore_au_state(&chain, effect.id(), state.as_deref()));
                    if let Err(warning) = restore {
                        warnings.push(warning);
                        continue;
                    }
                    chain.set_reflected_state(
                        effect.state_ref().map(|state_ref| state_ref.hash.clone()),
                    );
                    let valid = restore_plain_overrides(&chain, effect);
                    let processor = CompiledProcessor {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().id.clone(),
                        bypass_delay: None,
                        bypassed: AtomicBool::new(!effect.enabled()),
                        latency_samples: AtomicU32::new(sandbox_latency(&chain, block_frames)),
                        processor: CompiledProcessorKind::SandboxGain(chain),
                        timeline_midi_ledger: Some(Arc::new(TimelineMidiLedger::new())),
                        meter: None,
                        previewed: AtomicBool::new(false),
                    };
                    if valid {
                        processors.push(processor);
                    } else {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                    }
                    continue;
                }
                // ADR-0090: a plug-in's media is resolved here, on the non-RT side,
                // against the same map that feeds audio clip playback.
                let (pad_media, missing_media) = resolve_plugin_media(effect, media);
                if missing_media {
                    warnings.push(GraphCompileWarning {
                        code: "plugin_media_missing",
                        instance_id: effect.id(),
                    });
                }
                // An automated parameter is written from the lane below, and that
                // write would be audible on an adopted processor before this graph is
                // published, so those effects are never adopted.
                //
                // The live semantic Bus fader profile is the one exception: when the
                // base parameters and the whole active lane program equal the live
                // ones, it keeps the live instance and writes nothing to it. The
                // callback applies the lane values after publication.
                let adopted = if effect.plugin_id().backend
                    != float_core::PluginBackendKind::BuiltIn
                    || state.is_some()
                {
                    None
                } else if has_active_plugin_automation(track, effect.id()) {
                    (matches!(
                        self.profile,
                        CompileProfile::SemanticBusFader
                            | CompileProfile::SemanticBusPan
                            | CompileProfile::SemanticMusicMaking
                    ) && !self.offline_rendering)
                        .then(|| {
                            pool.adopt_automated(
                                effect,
                                project.meta().sample_rate(),
                                project.meta().tempo_map(),
                                active_plugin_lanes(track, effect.id()),
                                self.profile == CompileProfile::SemanticMusicMaking,
                            )
                        })
                        .flatten()
                        .map(|(processor, accepted)| {
                            kept_automated.push((effect.id(), accepted));
                            processor
                        })
                } else {
                    pool.adopt(
                        effect.id(),
                        &effect.plugin_id().id,
                        project.meta().sample_rate(),
                        effect.params(),
                        effect.media_slots(),
                    )
                };
                let processor = match effect.plugin_id().backend {
                    float_core::PluginBackendKind::BuiltIn => match state.as_deref() {
                        // A persisted state blob is the authority, so never adopt.
                        Some(state) => RtPluginProcessor::builtin_from_state_with_media(
                            &effect.plugin_id().id,
                            project.meta().sample_rate(),
                            state,
                            effect.latency_samples(),
                            &pad_media,
                        )
                        .map(Arc::new),
                        None => match adopted {
                            // Adoption carries DSP memory only. Parameters need no
                            // work: the pool proved they already match, and every
                            // parameter the project does not name is still at the
                            // default the processor was built with.
                            Some(existing) => Ok(existing),
                            // Built with no parameters on purpose: they are applied
                            // leniently below, so one unknown id cannot fail
                            // instantiation and cost the whole effect.
                            None => RtPluginProcessor::builtin_with_media(
                                &effect.plugin_id().id,
                                project.meta().sample_rate(),
                                &BTreeMap::new(),
                                effect.latency_samples(),
                                &pad_media,
                            )
                            .map(Arc::new),
                        },
                    },
                    _ => Err(float_plugin::PluginError::NotFound(
                        effect.plugin_id().id.clone(),
                    )),
                };
                match processor {
                    Ok(processor) => {
                        let latency_samples = processor.latency_samples();
                        let timeline_midi_ledger = processor.is_instrument().then(|| {
                            pool.entries
                                .get(&effect.id())
                                .filter(|entry| Arc::ptr_eq(&entry.processor, &processor))
                                .and_then(|entry| {
                                    entry.timeline_midi_ledger.as_ref().map(Arc::clone)
                                })
                                .unwrap_or_else(|| Arc::new(TimelineMidiLedger::new()))
                        });
                        processors.push(CompiledProcessor {
                            instance_id: effect.id(),
                            plugin_id: effect.plugin_id().id.clone(),
                            bypass_delay: None,
                            bypassed: AtomicBool::new(!effect.enabled()),
                            latency_samples: std::sync::atomic::AtomicU32::new(latency_samples),
                            processor: CompiledProcessorKind::BuiltIn(processor),
                            timeline_midi_ledger,
                            meter: Some(Arc::new(crate::metering::InstanceMeterTap::new(
                                project.meta().sample_rate(),
                                effect.plugin_id().id == "float.eq",
                                effect.plugin_id().id == "float.eq"
                                    || float_dsp::physical::registration(&effect.plugin_id().id)
                                        .is_some(),
                            ))),
                            previewed: AtomicBool::new(false),
                        });
                    }
                    Err(float_plugin::PluginError::InvalidState) => {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_state_load_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                    Err(_) => {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_instantiate_failed",
                            instance_id: effect.id(),
                        });
                        continue;
                    }
                }
                if let Some(processor) = processors.last().filter(|processor| {
                    !kept_automated
                        .iter()
                        .any(|(instance, _)| *instance == processor.instance_id)
                }) {
                    // One rejected parameter must not cost the whole effect. Dropping
                    // the processor here turned a single bad value — a legacy project,
                    // a renamed parameter — into a silently bypassed effect. The
                    // parameter keeps its built-in default and the warning still
                    // surfaces (phase 0086).
                    let mut rejected = false;
                    for (parameter, value) in effect.params() {
                        if !processor.set_parameter_rt(None, parameter, *value, 0) {
                            rejected = true;
                        }
                    }
                    if rejected {
                        warnings.push(GraphCompileWarning {
                            code: "plugin_parameter_invalid",
                            instance_id: effect.id(),
                        });
                    }
                }
            }
            let hosted_chain = if hosted_specs.len() == enabled_effects.len() && clap_only {
                let retained = (matches!(
                    self.profile,
                    CompileProfile::SemanticSelfClap | CompileProfile::SemanticMusicMaking
                ) && !self.offline_rendering)
                    .then(|| pool.hosted.get(&track.id()))
                    .flatten()
                    .filter(|entry| {
                        entry.kind == track.kind()
                            && entry.sample_rate == project.meta().sample_rate()
                            && entry.effects.len() == track.chain().len()
                            && entry
                                .effects
                                .iter()
                                .zip(track.chain())
                                .all(|(before, after)| {
                                    self.captured_effect_equivalent(before, after)
                                })
                    })
                    .map(|entry| Arc::clone(&entry.chain));
                match retained.or_else(|| {
                    self_clap_binary_path().and_then(|path| {
                        RetainedClapChain::load(
                            path,
                            project.meta().sample_rate(),
                            MAX_HOSTED_BLOCK_FRAMES,
                            MAX_HOSTED_EVENTS,
                            &hosted_specs,
                        )
                        .ok()
                        .map(Arc::new)
                    })
                }) {
                    Some(chain) => {
                        processors = hosted_processors;
                        Some(chain)
                    }
                    None => {
                        for effect in enabled_effects {
                            warnings.push(GraphCompileWarning {
                                code: "plugin_instantiate_failed",
                                instance_id: effect.id(),
                            });
                        }
                        processors.clear();
                        None
                    }
                }
            } else {
                None
            };
            // Catalog validation precedes any lane setter, especially on an adopted
            // live native instance. Provisional shape admission above is not permission.
            if self.profile == CompileProfile::SemanticMusicMaking {
                for lane in track
                    .automation()
                    .iter()
                    .filter(|lane| lane.state() == &AutomationLaneState::Active)
                {
                    if let AutomationTarget::Plugin {
                        instance_id,
                        param_id,
                        ..
                    } = lane.target()
                    {
                        // A processor that degraded with a warning has no lane in
                        // Legacy either (`continue` below), so it is not refused.
                        let valid = processors
                            .iter()
                            .find(|p| p.instance_id == *instance_id)
                            .is_none_or(|p| {
                                if let CompiledProcessorKind::SandboxGain(chain) = &p.processor
                                    && chain.is_clap_child()
                                {
                                    return pool
                                        .foreign
                                        .get(instance_id)
                                        .is_some_and(|entry| entry.clap_lanes.contains(lane))
                                        || external_clap_parameter_id(param_id).is_some_and(
                                            |id| {
                                                chain.clap_lane_is_valid(
                                                    id,
                                                    lane.points().iter().map(|point| point.value),
                                                )
                                            },
                                        );
                                }
                                lane.points().iter().all(|point| {
                                    p.music_parameter_value_is_safe(param_id, point.value)
                                })
                            });
                        if !valid {
                            skipped_lanes.push(lane.clone());
                            warnings.push(GraphCompileWarning {
                                code: "plugin_automation_skipped",
                                instance_id: *instance_id,
                            });
                        }
                    }
                }
            }
            let mut automation = Vec::new();
            let mut track_automation = Vec::new();
            for lane in track
                .automation()
                .iter()
                .filter(|lane| lane.state() == &AutomationLaneState::Active)
            {
                if skipped_lanes.contains(lane) {
                    continue;
                }
                let points = lane_points(project, lane);
                if points.is_empty() {
                    continue;
                }
                match lane.target() {
                    AutomationTarget::Plugin {
                        instance_id,
                        param_id,
                        ..
                    } => {
                        let Some(processor) = processors
                            .iter()
                            .position(|processor| processor.instance_id == *instance_id)
                        else {
                            continue;
                        };
                        if let Some((_, accepted)) = kept_automated
                            .iter()
                            .find(|(instance, _)| instance == instance_id)
                        {
                            // A kept live instance is never written while compiling. Its
                            // live graph already accepted exactly this lane.
                            if accepted.iter().any(|(parameter, accepted)| {
                                parameter == param_id && *accepted == points
                            }) {
                                automation.push(CompiledAutomation {
                                    processor,
                                    parameter: param_id.clone(),
                                    values: CompiledAutomationValues::new(points),
                                    native_event_stride: 1,
                                });
                            }
                            continue;
                        }
                        if self.profile == CompileProfile::SemanticMusicMaking
                            || processors[processor].set_parameter_rt(
                                hosted_chain.as_deref(),
                                param_id,
                                points[0].value,
                                0,
                            )
                        {
                            automation.push(CompiledAutomation {
                                processor,
                                parameter: param_id.clone(),
                                values: CompiledAutomationValues::new(points),
                                native_event_stride: 1,
                            });
                        }
                    }
                    AutomationTarget::TrackFader { track: target } if *target == track.id() => {
                        track_automation.push(CompiledTrackParam {
                            kind: CompiledTrackParamKind::Fader,
                            values: CompiledAutomationValues::new(points),
                        });
                    }
                    AutomationTarget::TrackPan { track: target } if *target == track.id() => {
                        track_automation.push(CompiledTrackParam {
                            kind: CompiledTrackParamKind::Pan,
                            values: CompiledAutomationValues::new(points),
                        });
                    }
                    AutomationTarget::TrackFader { .. } | AutomationTarget::TrackPan { .. } => {}
                }
            }
            // All lanes of one VST3/AU instance share its per-block event queue.
            for index in 0..automation.len() {
                let processor = automation[index].processor;
                if matches!(
                    processors[processor].processor,
                    CompiledProcessorKind::SandboxGain(_)
                ) {
                    let lanes = automation
                        .iter()
                        .filter(|lane| lane.processor == processor)
                        .count();
                    automation[index].native_event_stride =
                        native_automation_event_stride(lanes, block_frames);
                }
            }
            let mut clips = Vec::new();
            let mut midi_notes = Vec::new();
            let mut midi_events = Vec::new();
            for clip in track.clips() {
                match &clip.content {
                    float_core::ClipContent::Audio(audio) => {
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
                        let mut source_start = usize::try_from(audio.source_start.get())
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                        let mut source_len = usize::try_from(audio.source_len)
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                        // A loop's render duration is one selected pass, not
                        // its (possibly fractional) timeline repetition count.
                        let window = clip.region_window();
                        let cycle = window.and_then(|w| w.period.map(|p| (p, w.offset)));
                        if cycle.is_some() {
                            clip.validate()
                                .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                            if source_start
                                .checked_add(source_len)
                                .is_none_or(|end| end > buffer.frames())
                            {
                                return Err(GraphCompileError::InvalidTimelineRange);
                            }
                        }
                        let fit = audio.stretch == StretchMode::FitMusicalLength;
                        // Only legacy SetClipLoop has an open-ended audio window.
                        // Its native/Rate pass wraps at the rendered source length,
                        // even across tempo changes, unlike an explicit beat grid.
                        let source_loop = !fit && window.is_some_and(|w| w.max_length.is_none());
                        let musical_cycle = cycle.filter(|_| {
                            !source_loop && matches!(clip.extent, ClipExtent::Musical { .. })
                        });
                        let mut musical_spans = if let Some((period, offset)) = musical_cycle {
                            resolve_musical_loop(
                                clip,
                                project.meta().tempo_map(),
                                period,
                                offset,
                                fit,
                            )?
                        } else {
                            Vec::new()
                        };
                        let factor = match audio.stretch {
                            StretchMode::None => 1.0,
                            StretchMode::Rate(factor) => factor,
                            StretchMode::FitMusicalLength => {
                                let frames = if let Some(span) = musical_spans.first() {
                                    span.fit_frames
                                } else if let Some((period, _)) = cycle {
                                    usize::try_from(period)
                                        .map_err(|_| GraphCompileError::InvalidTimelineRange)?
                                } else {
                                    timeline_len
                                };
                                frames as f64 / source_len.max(1) as f64
                            }
                        };
                        let precompiled = if audio.stretch == StretchMode::None
                            && audio.pitch_semitones.abs() < 1.0e-9
                        {
                            None
                        } else {
                            let source_identity = project
                                .pool()
                                .iter()
                                .find(|asset| asset.id() == audio.media_id)
                                .map(|asset| *blake3::hash(asset.hash().as_bytes()).as_bytes())
                                .unwrap_or_else(|| {
                                    *blake3::hash(audio.media_id.as_uuid().as_bytes()).as_bytes()
                                });
                            let key = PrecompileKey {
                                media: audio.media_id,
                                source_identity,
                                source_start,
                                source_len,
                                sample_rate: buffer.sample_rate(),
                                channels: buffer.channels(),
                                pitch_bits: audio.pitch_semitones.to_bits(),
                                duration_bits: factor.to_bits(),
                            };
                            let rendered = if fit && !musical_spans.is_empty() {
                                self.precompile_musical_loop(buffer, key, &mut musical_spans)?
                            } else {
                                self.precompile_audio(buffer, key)?
                            };
                            source_start = 0;
                            source_len = rendered.len() / usize::from(buffer.channels());
                            Some(rendered)
                        };
                        let loop_phase = match cycle {
                            Some((_, offset)) if source_loop => {
                                let frames = clip
                                    .source_loop_frames(project.meta().tempo_map())
                                    .map_err(|_| GraphCompileError::InvalidTimelineRange)?
                                    .unwrap_or(offset);
                                i128::from(frames).rem_euclid(source_len.max(1) as i128) as usize
                            }
                            Some((period, offset)) => {
                                ((offset.rem_euclid(period) as u128 * source_len as u128)
                                    / period as u128) as usize
                            }
                            None => 0,
                        };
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
                            id: clip.id,
                            timeline_start,
                            timeline_len,
                            render_end: i64::MAX,
                            source_start,
                            source_len,
                            buffer: buffer.clone(),
                            cursor: if precompiled.is_some() || buffer.is_resident() {
                                None
                            } else if let Some(reader) =
                                pool.clip_readers.get(&clip.id).filter(|reader| {
                                    musical_cycle.is_none()
                                        && reader.buffer.shares_storage_with(buffer)
                                        && reader.timeline_start == timeline_start
                                        && reader.timeline_len == timeline_len
                                        && reader.source_start == source_start
                                        && reader.source_len == source_len
                                        && reader.reversed == clip.reversed
                                        && reader.looped == audio.looped
                                        && reader.loop_phase == loop_phase
                                })
                            {
                                Some(reader.cursor.clone())
                            } else {
                                let relative = pool
                                    .transport_sample
                                    .and_then(|sample| {
                                        usize::try_from(
                                            sample
                                                .saturating_sub(i64::from(
                                                    pool.track_delays
                                                        .get(&track.id())
                                                        .copied()
                                                        .unwrap_or(0),
                                                ))
                                                .saturating_sub(timeline_start),
                                        )
                                        .ok()
                                    })
                                    .unwrap_or(0);
                                let relative = if musical_cycle.is_some() {
                                    let sample = timeline_start.saturating_add(
                                        i64::try_from(relative).unwrap_or(i64::MAX),
                                    );
                                    musical_span_at(&musical_spans, sample)
                                        .map_or(0, |(_, frame)| {
                                            frame.min(source_len.saturating_sub(1))
                                        })
                                } else if audio.looped && source_len != 0 {
                                    relative.saturating_add(loop_phase) % source_len
                                } else {
                                    relative.min(source_len.saturating_sub(1))
                                };
                                let source_relative = if clip.reversed {
                                    source_len.saturating_sub(1).saturating_sub(relative)
                                } else {
                                    relative
                                };
                                Some(
                                    buffer
                                        .cursor(
                                            source_start.saturating_add(source_relative),
                                            clip.reversed,
                                        )
                                        .map_err(|_| GraphCompileError::MediaReadAhead)?,
                                )
                            },
                            precompiled,
                            channels: buffer.channels(),
                            gain_bits: AtomicU32::new(db_to_gain(clip.gain.get()).to_bits()),
                            fade_in,
                            fade_out,
                            muted: std::sync::atomic::AtomicBool::new(clip.muted),
                            reversed: std::sync::atomic::AtomicBool::new(clip.reversed),
                            looped: audio.looped,
                            loop_phase,
                            musical_cycle,
                            musical_spans,
                        });
                    }
                    float_core::ClipContent::Midi(midi) => {
                        compile_midi_notes(
                            clip.id,
                            clip.placement,
                            midi,
                            clip.muted,
                            project.meta().tempo_map(),
                            &mut midi_notes,
                        )?;
                        compile_midi_events(
                            clip.id,
                            clip.placement,
                            midi,
                            clip.muted,
                            project.meta().tempo_map(),
                            &mut midi_events,
                        )?;
                    }
                }
            }
            let chain_latency = hosted_chain.as_ref().map_or_else(
                || {
                    processors
                        .iter()
                        .map(CompiledProcessor::latency_samples)
                        .sum()
                },
                |chain| chain.latency_samples(),
            );
            let instrument_processors: Vec<usize> = processors
                .iter()
                .enumerate()
                .filter_map(|(index, processor)| processor.is_instrument().then_some(index))
                .collect();
            let external_midi_processors = external_midi_processor_indices(&processors);
            let timeline_midi_ledgers = processors
                .iter()
                .map(|processor| processor.timeline_midi_ledger.clone())
                .collect();
            // Note-off order differs from the note-on sort order. Precompute a
            // separate end-sample index so the audio callback can find only
            // the notes ending at this sample instead of scanning the song.
            let mut midi_note_off_indices = (0..midi_notes.len()).collect::<Vec<_>>();
            midi_note_off_indices.sort_by_key(|&index| (midi_notes[index].end_sample, index));
            // Only a plug-in that generates audio from notes replaces the
            // track's built-in preview tone. Treating every MIDI-capable
            // processor as a sound source silenced a MIDI track whose chain was
            // just an effect listening for controllers, which is what a VST3
            // effect with an event input bus looks like.
            let has_external_instrument = processors.iter().any(|processor| {
                matches!(
                    &processor.processor,
                    CompiledProcessorKind::SandboxGain(chain) if chain.is_instrument()
                )
            });
            let hosted_input_bytes = if hosted_chain.is_some() {
                block_frames.saturating_mul(std::mem::size_of::<AtomicStereoSample>())
            } else {
                0
            };
            let stage_bytes = staged_chain_payload_bytes(&processors, block_frames)
                .saturating_add(hosted_input_bytes);
            staged_payload_reserved = staged_payload_reserved.saturating_add(stage_bytes);
            let minimum_bytes =
                BufferPlan::minimum_payload_bytes(compiled_track_count, block_frames);
            let required = minimum_bytes
                .saturating_add(route_payload_reserved)
                .saturating_add(staged_payload_reserved);
            if required > MAX_GRAPH_TRACK_SCRATCH_BYTES {
                return Err(GraphCompileError::BufferBudgetExceeded {
                    required_bytes: required,
                    budget_bytes: MAX_GRAPH_TRACK_SCRATCH_BYTES,
                });
            }
            let staged = build_staged_chain(
                &processors,
                block_frames,
                pool,
                // Only live graph edits continue the same stream. Offline passes
                // reuse the child, but need a full delay of silence in each FIFO.
                self.profile == CompileProfile::SemanticMusicMaking && !self.offline_rendering,
            );
            tracks.push(CompiledTrack {
                staged,
                input_lag: AtomicU32::new(0),
                native_automation_epoch: AtomicU64::new(0),
                main_output_delay: crate::bus_stage::RouteDelay::new(
                    crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES,
                ),
                route_tap: None,
                has_external_instrument,
                silent_event_only: self.profile == CompileProfile::SemanticMusicMaking
                    && track.kind() == TrackKind::Midi
                    && track.chain().is_empty(),
                chain_latency: std::sync::atomic::AtomicU32::new(chain_latency),
                id: track.id(),
                kind: track.kind(),
                pitch_bend_range: track.pitch_bend_range(),
                pending_pitch_bend_range: AtomicBool::new(true),
                live_pitch_bend_channels: AtomicU16::new(0),
                skip_stem_source: false,
                group_bus: solo_plan.group_bus_of(track.id()),
                clips,
                midi_notes,
                midi_note_off_indices,
                midi_events,
                sample_rate: project.meta().sample_rate(),
                processors,
                instrument_processors,
                live_notes: (0..TIMELINE_MIDI_NOTE_STATES)
                    .map(|_| AtomicU16::new(0))
                    .collect::<Vec<_>>()
                    .into(),
                live_midi_reset: AtomicU8::new(0),
                live_builtin_reset_done: AtomicBool::new(false),
                pending_builtin_midi_reset: AtomicBool::new(false),
                live_reset_controls: (0..external_midi_processors.len())
                    .map(|_| AtomicU8::new(0))
                    .collect::<Vec<_>>()
                    .into_boxed_slice(),
                offline_rendering: self.offline_rendering,
                external_midi_processors,
                timeline_midi_ledgers,
                resume_after_stop: AtomicBool::new(false),
                pending_external_midi_reset: AtomicBool::new(false),
                automation,
                track_automation,
                hosted_input_scratch: if hosted_chain.is_some() {
                    (0..block_frames)
                        .map(|_| AtomicStereoSample::default())
                        .collect()
                } else {
                    Vec::new()
                },
                hosted_chain,
                compensated_delay: std::sync::atomic::AtomicU32::new(0),
                gain_db_bits: AtomicU64::new(track.volume().get().to_bits()),
                pan_bits: AtomicU64::new(track.pan().get().to_bits()),
                current_gain_db_bits: AtomicU64::new(track.volume().get().to_bits()),
                current_pan_bits: AtomicU64::new(track.pan().get().to_bits()),
                mix_ramp_remaining: AtomicU32::new(0),
                peak_left_bits: std::sync::atomic::AtomicU32::new(0),
                peak_right_bits: std::sync::atomic::AtomicU32::new(0),
                mute: AtomicBool::new(track.mute()),
                audible_by_solo: AtomicBool::new(solo_plan.output_audible(track)),
                send_by_solo: AtomicBool::new(solo_plan.send_audible(track)),
                last_midi_sample: AtomicI64::new(i64::MIN),
                external_event_cursor: SampleEventCursor::new(),
                external_note_on_cursor: SampleEventCursor::new(),
                external_note_off_cursor: SampleEventCursor::new(),
                nonfinite_samples_before_sanitization: AtomicU64::new(0),
            });
        }
        self.check_offline_cancellation()?;
        let maximum_latency = tracks
            .iter()
            .map(|track| track.chain_latency.load(Ordering::Acquire))
            .max()
            .unwrap_or(0);
        for track in &mut tracks {
            let chain_lat = track.chain_latency.load(Ordering::Acquire);
            track
                .compensated_delay
                .store(maximum_latency.saturating_sub(chain_lat), Ordering::Release);
        }
        let mut sends = project
            .mixer()
            .sends()
            .iter()
            .filter(|send| send.source_output.is_none() && send.destination_input.is_none())
            .filter_map(|send| {
                let source = tracks.iter().position(|track| track.id == send.source)?;
                let destination = tracks
                    .iter()
                    .position(|track| track.id == send.destination)?;
                if !matches!(
                    tracks[source].kind,
                    TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
                ) || tracks[destination].kind != TrackKind::Bus
                {
                    return None;
                }
                Some(CompiledSend {
                    source,
                    destination,
                    gain: db_to_gain(send.gain.get()),
                    enabled: send.enabled,
                    pre_fader: send.pre_fader,
                    group_output: false,
                    delay: crate::bus_stage::RouteDelay::new(
                        crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES,
                    ),
                })
            })
            .collect::<Vec<_>>();
        for group in project.track_groups() {
            let destination = tracks
                .iter()
                .position(|track| track.id == group.bus)
                .ok_or(GraphCompileError::InvalidPluginBusRoute(
                    "group bus is missing",
                ))?;
            for member in &group.members {
                let source = tracks.iter().position(|track| track.id == *member).ok_or(
                    GraphCompileError::InvalidPluginBusRoute("group member is missing"),
                )?;
                sends.push(CompiledSend {
                    source,
                    destination,
                    gain: 1.0,
                    enabled: true,
                    pre_fader: false,
                    group_output: true,
                    delay: crate::bus_stage::RouteDelay::new(
                        crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES,
                    ),
                });
            }
        }
        let port_routes = compile_port_routes(project, &tracks, &mut warnings);
        for route in &port_routes {
            let track = &mut tracks[route.source_track];
            if track.route_tap.is_none() {
                track.route_tap = Some(RouteTap::new());
            }
        }
        if self.profile == CompileProfile::SemanticMusicMaking
            && warnings
                .iter()
                .any(|warning| warning.code == "plugin_controller_state_restore_failed")
        {
            return Err(GraphCompileError::UnsupportedProfile {
                feature: "VST3 state restore",
                reason: "the plug-in controller rejected its persisted state",
            });
        }
        if self.profile == CompileProfile::SemanticSelfClap && !warnings.is_empty() {
            return Err(GraphCompileError::UnsupportedProfile {
                feature: "processor loading",
                reason: "the self-CLAP profile requires all processors to load without warnings",
            });
        }
        if self.profile == CompileProfile::SemanticMusicMaking {
            let mut bypass_payload_reserved = 0usize;
            for processor in tracks.iter_mut().flat_map(|track| &mut track.processors) {
                let retained_delay = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(plugin) => pool
                        .entries
                        .get(&processor.instance_id)
                        .filter(|entry| Arc::ptr_eq(&entry.processor, plugin))
                        .and_then(|entry| entry.bypass_delay.as_ref()),
                    CompiledProcessorKind::SandboxGain(chain) if !chain.is_instrument() => pool
                        .foreign
                        .get(&processor.instance_id)
                        .filter(|entry| Arc::ptr_eq(&entry.processor, chain))
                        .and_then(|entry| entry.bypass_delay.as_ref()),
                    _ => continue,
                };
                {
                    let latency = processor.latency_samples();
                    if latency as usize > crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES {
                        return Err(GraphCompileError::PdcCapacityExceeded {
                            required_frames: latency,
                            capacity_frames: crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES as u32,
                        });
                    }
                    bypass_payload_reserved = bypass_payload_reserved
                        .saturating_add((latency as usize + 1).saturating_mul(8));
                    let required =
                        BufferPlan::minimum_payload_bytes(compiled_track_count, block_frames)
                            .saturating_add(route_payload_reserved)
                            .saturating_add(staged_payload_reserved)
                            .saturating_add(bypass_payload_reserved);
                    if required > MAX_GRAPH_TRACK_SCRATCH_BYTES {
                        return Err(GraphCompileError::BufferBudgetExceeded {
                            required_bytes: required,
                            budget_bytes: MAX_GRAPH_TRACK_SCRATCH_BYTES,
                        });
                    }
                    {
                        // Retain the dry clock only with the exact adopted DSP instance.
                        // Both are governed by the graph's shared rendering state lease.
                        processor.bypass_delay = retained_delay
                            .filter(|delay| delay.delay() == latency)
                            .map(Arc::clone)
                            .or_else(|| {
                                let delay = crate::bus_stage::RouteDelay::new(latency as usize);
                                delay.set_delay(latency);
                                Some(Arc::new(delay))
                            });
                    }
                }
            }
        }
        let semantic_bundle = if self.profile != CompileProfile::LegacyCompatible {
            Some(compile_semantic_bundle(
                project,
                &tracks,
                &sends,
                &port_routes,
                self.profile,
            )?)
        } else {
            None
        };
        let kinds = tracks.iter().map(|track| track.kind).collect::<Vec<_>>();
        let edges = sends
            .iter()
            .filter(|send| send.enabled)
            .map(|send| (send.source, send.destination))
            .chain(
                port_routes
                    .iter()
                    .filter(|route| route.enabled)
                    .map(|route| (route.source_track, route.destination_track)),
            )
            .collect::<Vec<_>>();
        let legacy_serial_order = crate::bus_stage::plan_track_order(&kinds, &edges)?;
        let serial_order = semantic_bundle.as_ref().map_or_else(
            || legacy_serial_order.clone(),
            |bundle| bundle.serial_order.clone(),
        );
        let buffer_plan =
            BufferPlan::new(block_frames, &tracks, &sends, &port_routes, &serial_order)?;
        let graph_ir = GraphIR::compile(
            generation,
            &tracks,
            &sends,
            &port_routes,
            &buffer_plan,
            &serial_order,
        )?;
        let sample_rate = project.meta().sample_rate();
        let accent_click = Arc::new(generate_click_buffer(1800.0, 0.05, sample_rate));
        let normal_click = Arc::new(generate_click_buffer(1100.0, 0.05, sample_rate));
        let master = project
            .mixer()
            .master_track()
            .and_then(|id| tracks.iter().position(|track| track.id == id))
            .or_else(|| {
                tracks
                    .iter()
                    .position(|track| track.kind == TrackKind::Master)
            });
        let allocate_planes = |role| {
            let mut planned = buffer_plan
                .scratch_slots
                .iter()
                .filter(|slot| slot.role == role)
                .map(|slot| (slot.physical_index, slot.frames))
                .collect::<Vec<_>>();
            planned.sort_unstable_by_key(|(physical_index, _)| *physical_index);
            planned
                .into_iter()
                .map(|(_, frames)| (0..frames).map(|_| AtomicStereoSample::default()).collect())
        };
        let track_output_scratch = allocate_planes(ScratchRole::PostFader).collect();
        let track_pre_fader_scratch = allocate_planes(ScratchRole::PreFader).collect();
        let track_send_output_scratch = allocate_planes(ScratchRole::SendOutput).collect();
        let track_count = tracks.len();
        let pdc_history_plan = (0..2 * track_count + sends.len())
            .map(|_| AtomicUsize::new(0))
            .collect();
        let graph = CompiledGraph {
            clap_binaries,
            generation,
            parameter_revision: AtomicU64::new(0),
            static_rebuild_required_events: AtomicU64::new(0),
            #[cfg(debug_assertions)]
            stem_sources_selected: false,
            last_rendered_timeline_sample: AtomicI64::new(i64::MIN),
            transport_map: crate::transport_map::TransportMap::new(),
            tracks,
            sends,
            port_routes,
            graph_ir,
            semantic_bundle,
            block_frames,
            buffer_plan,
            master,
            master_meter: Arc::new(crate::metering::MasterMeter::new(sample_rate)),
            output_nonfinite_samples_before_sanitization: AtomicU64::new(0),
            track_output_scratch,
            track_pre_fader_scratch,
            track_send_output_scratch,
            latency_plan: LatencyPlan::new(track_count),
            warnings,
            skipped_lanes,
            drop_audit: Arc::new(AtomicBool::new(false)),
            external_rt_event_receiver_used: AtomicBool::new(false),
            tempo_map: project.meta().tempo_map().clone(),
            meter_map: project.meta().meter_map().clone(),
            sample_rate,
            loop_region: project.loop_region(),
            note_chase_enabled: AtomicBool::new(true),
            timeline_idle: AtomicBool::new(false),
            timeline_release_pending: AtomicBool::new(false),
            accent_click,
            normal_click,
            state_lease: Arc::clone(&pool.state_lease),
            lease_fallback_blocks: AtomicU64::new(0),
            pdc_history_plan,
        };
        graph.resolve_pdc_checked()?;
        let mut graph = graph;
        graph.refresh_prepared_contract();
        let uncompensated = graph
            .port_routes
            .iter()
            .filter(|route| route.uncompensated.load(Ordering::Acquire))
            .map(|route| route.warning_instance)
            .collect::<Vec<_>>();
        graph.warnings.extend(
            uncompensated
                .into_iter()
                .map(|instance_id| GraphCompileWarning {
                    code: "plugin_bus_route_latency_uncompensated",
                    instance_id,
                }),
        );
        Ok(graph)
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SemanticProductionBundle {
    profile: CompileProfile,
    graph: crate::semantic_graph_ir::GraphIr,
    caps: HashMap<InstanceId, crate::semantic_graph_ir::InstanceCaps>,
    latency: crate::semantic_graph_ir::LatencyPlan,
    chain_latencies: HashMap<TrackId, u32>,
    input_arrivals: HashMap<TrackId, u32>,
    output_lags: HashMap<TrackId, u32>,
    master_input_lag: u32,
    endpoint_lag: u32,
    serial_order: Vec<usize>,
}

fn external_midi_processor_indices(processors: &[CompiledProcessor]) -> Vec<usize> {
    processors
        .iter()
        .enumerate()
        .filter_map(|(index, processor)| match &processor.processor {
            CompiledProcessorKind::Hosted { .. } => Some(index),
            CompiledProcessorKind::SandboxGain(chain) if chain.accepts_midi() => Some(index),
            _ => None,
        })
        .collect()
}

fn validate_music_vst3_chain(
    chain: &SandboxGainChain,
    track_kind: TrackKind,
) -> Result<(), GraphCompileError> {
    // A disabled instrument is accepted like a disabled effect: the shared
    // staged renderer skips it exactly as Legacy does (no events, no bypass
    // delay, buses zeroed) and passes the instrument-less MIDI plane through.
    if !chain.is_cross_process() {
        return Err(GraphCompileError::UnsupportedProfile {
            feature: "VST3 sandbox",
            reason: "Music VST3 requires an isolated child process",
        });
    }
    // An instrument may expose only a sidechain input (Surge XT). It has no main
    // input, so the unrouted sidechain is fed silence like any auxiliary bus.
    if !foreign_bus_layout_is_valid(chain, track_kind, true) {
        return Err(GraphCompileError::UnsupportedProfile {
            feature: "VST3 bus layout",
            reason: "Music VST3 requires one stereo main output and a stereo main input, or no main input for a MIDI instrument, plus optional auxiliary buses",
        });
    }
    Ok(())
}

/// Main element zero carries the track chain. The shared staged renderer is
/// Legacy's: it takes the first active main-role bus as the chain bus, feeds a
/// mono main input from the left plane channel and duplicates a mono main
/// output to both plane channels. Every other active bus, whatever role the
/// adapter reports (Kontakt reports all sixteen outputs as main), is an
/// auxiliary/sidechain port: unrouted inputs receive silence and unrouted
/// outputs are not mixed, exactly as in Legacy.
fn music_foreign_bus_layout_is_valid(chain: &SandboxGainChain, track_kind: TrackKind) -> bool {
    foreign_bus_layout_is_valid(chain, track_kind, false)
}

// A restored instrument may defer its preset until process. Complete a silent
// packet before flushing explicit overrides or accepting the first note.
fn restore_external_clap(chain: &SandboxGainChain, bytes: &[u8], frames: usize) -> bool {
    if chain.load_state(bytes).is_err() {
        return false;
    }
    let silence = |ports: &[float_plugin_sandbox::SandboxBusDescriptor]| {
        ports
            .iter()
            .filter(|p| p.active)
            .map(|p| {
                float_plugin_sandbox::SandboxBusBuffer::new(
                    p.index,
                    p.channels,
                    chain.block_frames(),
                )
            })
            .collect::<Vec<_>>()
    };
    let inputs = silence(chain.input_bus_descriptors());
    let outputs = silence(chain.output_bus_descriptors());
    chain
        .process_bus_buffers_offline_block_checked(frames, &inputs, &outputs)
        .is_ok()
        && chain.rebase_offline_render_after_warmup().is_ok()
}

fn validate_external_clap_chain(
    chain: &SandboxGainChain,
    track_kind: TrackKind,
) -> Result<(), GraphCompileError> {
    if !chain.is_cross_process() || !foreign_bus_layout_is_valid(chain, track_kind, true) {
        return Err(GraphCompileError::UnsupportedProfile {
            feature: "external CLAP stage",
            reason: "requires an isolated child, a main output and either a main input or a note instrument on a MIDI track",
        });
    }
    Ok(())
}

fn foreign_bus_layout_is_valid(
    chain: &SandboxGainChain,
    track_kind: TrackKind,
    allow_sidechain_zero: bool,
) -> bool {
    use float_plugin_sandbox::{SandboxBusDescriptor, SandboxBusRole};
    let valid = |buses: &[SandboxBusDescriptor], main_required: bool| {
        let active = buses.iter().filter(|bus| bus.active).collect::<Vec<_>>();
        let first_main = active.iter().find(|bus| bus.role == SandboxBusRole::Main);
        let main_ok = match first_main {
            Some(main) => main.index == 0 && (1..=2).contains(&main.channels),
            None => !main_required,
        };
        main_ok
            && active
                .iter()
                .all(|bus| bus.index == 0 || (1..=64).contains(&bus.channels))
            // Bus zero is the chain bus only when it is that main bus.
            && active
                .iter()
                .all(|bus| bus.index != 0 || bus.role == SandboxBusRole::Main
                    // Instruments such as Surge XT can have only a sidechain.
                    || (allow_sidechain_zero && !main_required && bus.role == SandboxBusRole::Sidechain))
    };
    let input_ok = if chain.is_instrument() {
        track_kind == TrackKind::Midi
            && chain.accepts_midi()
            && valid(chain.input_bus_descriptors(), false)
    } else {
        valid(chain.input_bus_descriptors(), true)
    };
    input_ok && valid(chain.output_bus_descriptors(), true)
}

fn validate_music_au_chain(
    chain: &SandboxGainChain,
    track_kind: TrackKind,
) -> Result<(), GraphCompileError> {
    // A disabled instrument is Legacy's skip; see `validate_music_vst3_chain`.
    // A latency that moved after READY (for example after the persisted state
    // was restored) is the plug-in's current latency. The processor latency
    // and the semantic plan are both taken from it at compile time, exactly as
    // Legacy plans PDC; later changes are re-planned by the Service.
    if !chain.is_cross_process() {
        return Err(GraphCompileError::UnsupportedProfile {
            feature: "AU sandbox",
            reason: "Music AU requires an isolated child process",
        });
    }
    // The AU stereo stage renders main element zero. Native AUs such as Apple's
    // DLS also advertise auxiliary outputs, and effects may expose sidechain
    // inputs; unrouted ones stay unconnected, routed ones use Legacy port routes.
    if !music_foreign_bus_layout_is_valid(chain, track_kind) {
        return Err(GraphCompileError::UnsupportedProfile {
            feature: "AU bus layout",
            reason: "Music AU requires stereo main element zero plus optional auxiliary or sidechain elements",
        });
    }
    Ok(())
}

#[cfg(test)]
mod music_foreign_bus_layout_tests {
    use super::{TrackKind, music_foreign_bus_layout_is_valid};
    use float_plugin_sandbox::{
        SandboxBusDescriptor, SandboxBusDirection, SandboxBusRole, SandboxGainChain,
    };

    fn bus(
        direction: SandboxBusDirection,
        index: u32,
        role: SandboxBusRole,
        channels: u32,
    ) -> SandboxBusDescriptor {
        SandboxBusDescriptor {
            index,
            direction,
            role,
            channels,
            active: true,
            name: format!("bus {index}"),
        }
    }

    fn chain(
        inputs: Vec<SandboxBusDescriptor>,
        outputs: Vec<SandboxBusDescriptor>,
        instrument: bool,
    ) -> SandboxGainChain {
        SandboxGainChain::local_fallback(0).with_reported_layout_for_test(
            inputs,
            outputs,
            instrument,
            instrument,
            Vec::new(),
        )
    }

    use SandboxBusDirection::{Input, Output};
    use SandboxBusRole::{Auxiliary, Main, Sidechain};

    #[test]
    fn instrument_reporting_every_output_as_main_uses_bus_zero_like_legacy() {
        // Kontakt 8 VST3: sixteen stereo outputs, every one reported as main.
        let outputs = (0..16).map(|index| bus(Output, index, Main, 2)).collect();
        let kontakt = chain(Vec::new(), outputs, true);
        assert!(music_foreign_bus_layout_is_valid(&kontakt, TrackKind::Midi));
        assert!(!music_foreign_bus_layout_is_valid(
            &kontakt,
            TrackKind::Audio
        ));
    }

    #[test]
    fn vst3_instrument_with_only_a_sidechain_input_is_accepted() {
        // Surge XT 1.4.0 VST3: a sidechain at input zero and three main outputs.
        let outputs = || (0..3).map(|index| bus(Output, index, Main, 2)).collect();
        let sidechain = || vec![bus(Input, 0, Sidechain, 2)];
        let valid = super::foreign_bus_layout_is_valid;
        let surge = chain(sidechain(), outputs(), true);
        assert!(valid(&surge, TrackKind::Midi, true));
        assert!(!valid(&surge, TrackKind::Audio, true));
        // An effect still needs a main input to carry the track chain.
        let effect = chain(sidechain(), outputs(), false);
        assert!(!valid(&effect, TrackKind::Audio, true));
    }

    #[test]
    fn mono_main_effect_is_adapted_like_legacy() {
        // Mono AU effect: the staged renderer feeds the left plane channel and
        // duplicates the mono output, exactly as Legacy renders it.
        let mono = chain(
            vec![bus(Input, 0, Main, 1)],
            vec![bus(Output, 0, Main, 1)],
            false,
        );
        assert!(music_foreign_bus_layout_is_valid(&mono, TrackKind::Audio));
        let mono_sidechain = chain(
            vec![bus(Input, 0, Main, 1), bus(Input, 1, Sidechain, 1)],
            vec![bus(Output, 0, Main, 2), bus(Output, 1, Auxiliary, 2)],
            false,
        );
        assert!(music_foreign_bus_layout_is_valid(
            &mono_sidechain,
            TrackKind::Audio
        ));
    }

    #[test]
    fn chain_bus_must_be_the_first_main_bus_at_index_zero() {
        // Legacy would render bus 1 (the first main) while Music plans bus 0.
        let shifted = chain(
            vec![bus(Input, 0, Sidechain, 2), bus(Input, 1, Main, 2)],
            vec![bus(Output, 0, Main, 2)],
            false,
        );
        assert!(!music_foreign_bus_layout_is_valid(
            &shifted,
            TrackKind::Audio
        ));
        let no_main_output = chain(
            vec![bus(Input, 0, Main, 2)],
            vec![bus(Output, 0, Auxiliary, 2)],
            false,
        );
        assert!(!music_foreign_bus_layout_is_valid(
            &no_main_output,
            TrackKind::Audio
        ));
        let effect_without_input = chain(Vec::new(), vec![bus(Output, 0, Main, 2)], false);
        assert!(!music_foreign_bus_layout_is_valid(
            &effect_without_input,
            TrackKind::Audio
        ));
        let surround = chain(
            vec![bus(Input, 0, Main, 6)],
            vec![bus(Output, 0, Main, 6)],
            false,
        );
        assert!(!music_foreign_bus_layout_is_valid(
            &surround,
            TrackKind::Audio
        ));
    }

    fn processor(chain: SandboxGainChain) -> super::CompiledProcessor {
        use std::sync::atomic::{AtomicBool, AtomicU32};
        super::CompiledProcessor {
            bypass_delay: None,
            instance_id: float_core::InstanceId::from_uuid(uuid::Uuid::from_u128(0x0200_0a01)),
            plugin_id: "aumu:Sant:SpFi".to_owned(),
            latency_samples: AtomicU32::new(0),
            bypassed: AtomicBool::new(false),
            processor: super::CompiledProcessorKind::SandboxGain(std::sync::Arc::new(chain)),
            timeline_midi_ledger: None,
            meter: None,
            previewed: AtomicBool::new(false),
        }
    }

    #[test]
    fn au_instrument_plain_parameter_lane_is_accepted_like_legacy() {
        use float_plugin_sandbox::{SandboxParameterDomain, SandboxParameterInfo};
        // Spitfire's AU "Dynamics" (ID 20) as reported by the native AU child.
        let dynamics = |read_only: bool| SandboxParameterInfo {
            value_domain: SandboxParameterDomain::Plain,
            native_flags: Some(3_399_483_408),
            automatable: true,
            read_only,
            can_ramp: true,
            id: 20,
            name: "Dynamics".into(),
            step_count: 0,
            default_value: 1.0,
            default_plain: 1.0,
            unit: String::new(),
            min_plain: 0.0,
            max_plain: 1.0,
        };
        let instrument = |parameter| {
            processor(
                SandboxGainChain::local_fallback(0).with_reported_layout_for_test(
                    Vec::new(),
                    vec![bus(Output, 0, Main, 2)],
                    true,
                    true,
                    vec![parameter],
                ),
            )
        };
        let spitfire = instrument(dynamics(false));
        assert!(spitfire.music_parameter_value_is_safe("20", 0.6299));
        assert!(spitfire.music_parameter_value_is_safe("au:20", 0.7874));
        // Outside the actual domain, wrong format, unknown or read-only stay refused.
        assert!(!spitfire.music_parameter_value_is_safe("20", 1.5));
        assert!(!spitfire.music_parameter_value_is_safe("vst3:20", 0.5));
        assert!(!spitfire.music_parameter_value_is_safe("21", 0.5));
        assert!(!instrument(dynamics(true)).music_parameter_value_is_safe("20", 0.5));
    }
}

fn compile_semantic_bundle(
    project: &Project,
    tracks: &[CompiledTrack],
    sends: &[CompiledSend],
    port_routes: &[CompiledPortRoute],
    profile: CompileProfile,
) -> Result<SemanticProductionBundle, GraphCompileError> {
    use crate::semantic_graph_ir::{
        Capacity, InstanceCaps, NodeId, SampleFormat, evaluate_latency,
        lower_project_with_port_routes,
    };
    use std::collections::{BTreeMap, BTreeSet, HashMap as StdHashMap};

    let mut caps = HashMap::new();
    for track in project.tracks() {
        if profile == CompileProfile::SemanticMusicMaking {
            // A retained chain must be exact; a CLAP descriptor Legacy never hosts
            // is a passthrough below. Hosted processors index the retained chain in
            // the order they were compiled.
            let compiled = tracks.iter().find(|candidate| candidate.id == track.id());
            let exact = compiled.is_none_or(|compiled| {
                compiled.hosted_chain.as_ref().is_none_or(|chain| {
                    chain.latency_samples() == 0
                        && compiled.processors.iter().enumerate().all(|(index, processor)| {
                            matches!(&processor.processor, CompiledProcessorKind::Hosted { chain_index, .. } if *chain_index == index)
                                && track.chain().iter().any(|effect| {
                                    effect.id() == processor.instance_id
                                        && effect.enabled()
                                        && effect.plugin_id().backend
                                            == float_core::PluginBackendKind::Clap
                                        && effect.plugin_id().id == processor.plugin_id
                                        && HostedProcessorKind::from_plugin_id(&effect.plugin_id().id)
                                            .is_some()
                                })
                        })
                })
            });
            if !exact {
                return Err(GraphCompileError::UnsupportedProfile {
                    feature: "self-CLAP chain",
                    reason: "the complete self-EQ chain must load with zero latency",
                });
            }
        } else if profile == CompileProfile::SemanticSelfClap
            && track
                .chain()
                .iter()
                .any(|effect| effect.plugin_id().backend == float_core::PluginBackendKind::Clap)
        {
            let compiled = tracks.iter().find(|candidate| candidate.id == track.id());
            let exact = compiled.is_some_and(|compiled| {
                compiled
                    .hosted_chain
                    .as_ref()
                    .is_some_and(|chain| chain.latency_samples() == 0)
                    && compiled.processors.len() == track.chain().len()
                    && compiled
                        .processors
                        .iter()
                        .zip(track.chain())
                        .enumerate()
                        .all(|(index, (processor, effect))| {
                            processor.instance_id == effect.id()
                                && processor.plugin_id == effect.plugin_id().id
                                && effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                                && HostedProcessorKind::from_plugin_id(&effect.plugin_id().id).is_some()
                                && matches!(&processor.processor, CompiledProcessorKind::Hosted { chain_index, .. } if *chain_index == index)
                        })
            });
            if !exact {
                return Err(GraphCompileError::UnsupportedProfile {
                    feature: "self-CLAP chain",
                    reason: "the complete self-EQ chain must load with zero latency",
                });
            }
        }
        for effect in track.chain() {
            let compiled_track = tracks.iter().find(|candidate| candidate.id == track.id());
            let processor = compiled_track.and_then(|candidate| {
                candidate
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == effect.id())
            });
            let Some(processor) = processor else {
                if profile == CompileProfile::SemanticMusicMaking {
                    // Legacy degrades a processor that cannot load (missing or
                    // disabled plug-in, unknown or bypassed CLAP, ...) to an
                    // exact zero-latency passthrough and reports the compile
                    // warning. The shared renderer has no instance for it, so
                    // the semantic model carries the same identity passthrough.
                    // A MIDI track's first slot keeps its instrument position.
                    let instrument_slot = track.kind() == TrackKind::Midi
                        && track.chain().first().map(float_core::EffectInstance::id)
                            == Some(effect.id());
                    caps.insert(
                        effect.id(),
                        InstanceCaps {
                            role: if instrument_slot {
                                crate::semantic_graph_ir::InstanceRole::Instrument
                            } else {
                                crate::semantic_graph_ir::InstanceRole::Effect
                            },
                            input_buses: BTreeSet::from([0]),
                            output_buses: BTreeSet::from([0]),
                            input_channels: BTreeMap::from([(0, 2)]),
                            output_channels: BTreeMap::from([(0, 2)]),
                            output_latency_frames: BTreeMap::from([(0, 0)]),
                            main_output_bus: Some(0),
                            ..InstanceCaps::default()
                        },
                    );
                    continue;
                }
                return Err(GraphCompileError::UnsupportedProfile {
                    feature: "compiled processor instance",
                    reason: "the strict profile requires every persisted processor to have an exact compiled instance",
                });
            };
            if profile == CompileProfile::SemanticMusicMaking
                && effect.plugin_id().backend == float_core::PluginBackendKind::Clap
                && !is_retained_self_clap(effect.plugin_id())
            {
                let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
                    return Err(GraphCompileError::UnsupportedProfile {
                        feature: "external CLAP stage",
                        reason: "external CLAP must run in the sandbox",
                    });
                };
                validate_external_clap_chain(chain, track.kind())?;
            }
            if profile == CompileProfile::SemanticMusicMaking
                && effect.plugin_id().backend == float_core::PluginBackendKind::Vst3
            {
                let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
                    return Err(GraphCompileError::UnsupportedProfile {
                        feature: "VST3 sandbox",
                        reason: "the VST3 instance must be hosted in the sandbox",
                    });
                };
                validate_music_vst3_chain(chain, track.kind())?;
            }
            if profile == CompileProfile::SemanticMusicMaking
                && effect.plugin_id().backend == float_core::PluginBackendKind::Au
            {
                let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
                    return Err(GraphCompileError::UnsupportedProfile {
                        feature: "AU sandbox",
                        reason: "the AU instance must be hosted in the sandbox",
                    });
                };
                validate_music_au_chain(chain, track.kind())?;
            }
            let latency = processor.latency_samples();
            let mut input_buses = BTreeSet::from([0]);
            let mut output_buses = BTreeSet::from([0]);
            let mut input_channels = BTreeMap::from([(0, 2)]);
            let mut output_channels = BTreeMap::from([(0, 2)]);
            let mut output_latency_frames = BTreeMap::from([(0, u64::from(latency))]);
            if profile == CompileProfile::SemanticMusicMaking
                && let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
            {
                // Declare the actual auxiliary/sidechain buses so plugin port
                // routes resolve against real ports. Every bus of a staged
                // sandbox shares the instance latency (one aligned FIFO each).
                for bus in chain
                    .input_bus_descriptors()
                    .iter()
                    .filter(|bus| bus.active && bus.index != 0)
                {
                    input_buses.insert(bus.index);
                    input_channels.insert(bus.index, u16::try_from(bus.channels).unwrap_or(0));
                }
                for bus in chain
                    .output_bus_descriptors()
                    .iter()
                    .filter(|bus| bus.active && bus.index != 0)
                {
                    output_buses.insert(bus.index);
                    output_channels.insert(bus.index, u16::try_from(bus.channels).unwrap_or(0));
                    output_latency_frames.insert(bus.index, u64::from(latency));
                }
            }
            // The semantic track chain carries stereo between nodes. A zero-input
            // instrument ignores its virtual chain input; its actual output and
            // all active buses were checked above before constructing this edge.
            caps.insert(
                effect.id(),
                InstanceCaps {
                    role: match &processor.processor {
                        CompiledProcessorKind::BuiltIn(plugin) if plugin.is_instrument() => {
                            crate::semantic_graph_ir::InstanceRole::Instrument
                        }
                        CompiledProcessorKind::SandboxGain(chain) if chain.is_instrument() => {
                            crate::semantic_graph_ir::InstanceRole::Instrument
                        }
                        _ => crate::semantic_graph_ir::InstanceRole::Effect,
                    },
                    input_buses,
                    output_buses,
                    input_channels,
                    output_channels,
                    output_latency_frames,
                    main_output_bus: Some(0),
                    ..InstanceCaps::default()
                },
            );
        }
    }
    let capacity = Capacity {
        max_nodes: 65_536,
        max_edges: 131_072,
        max_delay_frames: u64::from(crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES as u32),
        sample_format: SampleFormat::PlanarF32,
    };
    // Music lowers exactly the plugin port routes the shared route compiler
    // resolved; the others were dropped with a Legacy degrade warning.
    let admitted_port_sends = (profile == CompileProfile::SemanticMusicMaking).then(|| {
        port_routes
            .iter()
            .map(|route| route.send_index)
            .collect::<std::collections::HashSet<_>>()
    });
    let graph =
        lower_project_with_port_routes(project, &caps, capacity, admitted_port_sends.as_ref())
            .map_err(|_| GraphCompileError::UnsupportedProfile {
                feature: "semantic graph",
                reason: "the production semantic compiler rejected this project",
            })?;
    let latency =
        evaluate_latency(&graph, &caps).map_err(|_| GraphCompileError::UnsupportedProfile {
            feature: "semantic latency",
            reason: "the production semantic latency plan could not be prepared",
        })?;
    let mut chain_latencies = HashMap::new();
    let mut input_arrivals = HashMap::new();
    let mut output_lags = HashMap::new();
    for track in project.tracks() {
        // Semantic MIDI instruments precede Mix, but the production staged chain
        // still owns that instrument. Its event/source clock must start at the
        // instrument input, not at the post-instrument Mix arrival (which would
        // delay MIDI by the instrument latency a second time).
        let input_node = track
            .chain()
            .first()
            .filter(|effect| {
                track.kind() == TrackKind::Midi
                    && caps.get(&effect.id()).is_some_and(|c| {
                        c.role == crate::semantic_graph_ir::InstanceRole::Instrument
                    })
            })
            .map_or(NodeId::Mix(track.id()), |effect| {
                NodeId::Instrument(effect.id())
            });
        let input = latency
            .input_arrival_frames
            .get(&input_node)
            .copied()
            .ok_or(GraphCompileError::UnsupportedProfile {
                feature: "semantic track input latency",
                reason: "the evaluated semantic plan omitted a track mix input",
            })?;
        let output = latency
            .output_lag_frames
            .get(&NodeId::PostFaderTap(track.id()))
            .copied()
            .ok_or(GraphCompileError::UnsupportedProfile {
                feature: "semantic track output latency",
                reason: "the evaluated semantic plan omitted a post-fader output",
            })?;
        let input = u32::try_from(input).map_err(|_| GraphCompileError::UnsupportedProfile {
            feature: "semantic latency range",
            reason: "track input latency exceeds production range",
        })?;
        let output = u32::try_from(output).map_err(|_| GraphCompileError::UnsupportedProfile {
            feature: "semantic latency range",
            reason: "track output latency exceeds production range",
        })?;
        let total = output
            .checked_sub(input)
            .ok_or(GraphCompileError::UnsupportedProfile {
                feature: "semantic latency order",
                reason: "track output latency precedes its input arrival",
            })?;
        input_arrivals.insert(track.id(), input);
        output_lags.insert(track.id(), output);
        chain_latencies.insert(track.id(), total);
    }
    let master_id =
        project
            .mixer()
            .master_track()
            .ok_or(GraphCompileError::UnsupportedProfile {
                feature: "semantic master output",
                reason: "the semantic plan requires an explicit master track",
            })?;
    let master_input_lag = u32::try_from(
        *latency
            .input_arrival_frames
            .get(&NodeId::Mix(master_id))
            .ok_or(GraphCompileError::UnsupportedProfile {
                feature: "semantic master input latency",
                reason: "the evaluated semantic plan omitted the master mix input",
            })?,
    )
    .map_err(|_| GraphCompileError::UnsupportedProfile {
        feature: "semantic latency range",
        reason: "master input latency exceeds production range",
    })?;
    let endpoint_lag = u32::try_from(latency.final_output_lag_frames).map_err(|_| {
        GraphCompileError::UnsupportedProfile {
            feature: "semantic latency range",
            reason: "semantic output latency exceeds production range",
        }
    })?;
    let mut master_input_lag = master_input_lag;
    let mut endpoint_lag = endpoint_lag;
    if profile == CompileProfile::SemanticMusicMaking && !port_routes.is_empty() {
        // A plugin port route aligns by raising the destination track's input
        // (Legacy), whereas the semantic evaluator would delay only the target
        // processor node. The shared renderer implements the Legacy topology, so
        // adopt Legacy's route-aware delay plan verbatim for these graphs.
        let master = tracks.iter().position(|track| track.id == master_id);
        let plan = legacy_route_latency_plan(tracks, sends, port_routes, master)?;
        for (index, track) in tracks.iter().enumerate() {
            input_arrivals.insert(track.id, plan.inputs[index]);
            output_lags.insert(track.id, plan.outputs[index]);
            chain_latencies.insert(track.id, plan.chain_latencies[index]);
        }
        master_input_lag = plan.master_input_lag;
        endpoint_lag = plan
            .endpoint_lag
            .ok_or(GraphCompileError::UnsupportedProfile {
                feature: "semantic master output",
                reason: "the semantic plan requires an explicit master track",
            })?;
    }
    let track_index: StdHashMap<_, _> = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    let instance_owner: StdHashMap<_, _> = project
        .tracks()
        .iter()
        .flat_map(|track| {
            track
                .chain()
                .iter()
                .map(move |effect| (effect.id(), track.id()))
        })
        .collect();
    let owner = |node: NodeId| -> Option<TrackId> {
        match node {
            NodeId::Source(track)
            | NodeId::Silence(track)
            | NodeId::GainPan(track)
            | NodeId::PreFaderTap(track)
            | NodeId::PostFaderTap(track)
            | NodeId::Mix(track) => Some(track),
            NodeId::Processor(instance) | NodeId::Instrument(instance) => {
                instance_owner.get(&instance).copied()
            }
            NodeId::Output => None,
        }
    };
    let dependencies = graph
        .edges
        .iter()
        .filter(|edge| edge.enabled)
        .filter_map(|edge| {
            let source = owner(edge.source)?;
            let destination = owner(edge.destination)?;
            (source != destination).then_some((source, destination))
        })
        .filter_map(|(source, destination)| {
            Some((*track_index.get(&source)?, *track_index.get(&destination)?))
        });
    let mut dependencies = dependencies.collect::<Vec<_>>();
    dependencies.sort_unstable();
    dependencies.dedup();
    let kinds = tracks.iter().map(|track| track.kind).collect::<Vec<_>>();
    let serial_order = crate::bus_stage::plan_track_order(&kinds, &dependencies)?;
    Ok(SemanticProductionBundle {
        profile,
        graph,
        caps,
        latency,
        chain_latencies,
        input_arrivals,
        output_lags,
        master_input_lag,
        endpoint_lag,
        serial_order,
    })
}

/// Legacy route-aware delay plan, evaluated off the RT path at compile time.
struct LegacyRouteLatencyPlan {
    inputs: Vec<u32>,
    outputs: Vec<u32>,
    chain_latencies: Vec<u32>,
    master_input_lag: u32,
    endpoint_lag: Option<u32>,
}

/// Mirrors the Legacy branch of [`CompiledGraph::resolve_routing_latency`]
/// for a graph that is not yet published. Keep both in step.
fn legacy_route_latency_plan(
    tracks: &[CompiledTrack],
    sends: &[CompiledSend],
    port_routes: &[CompiledPortRoute],
    master: Option<usize>,
) -> Result<LegacyRouteLatencyPlan, GraphCompileError> {
    let chain_latencies = tracks
        .iter()
        .map(|track| {
            track.hosted_chain.as_ref().map_or_else(
                || track.processors.iter().map(|p| p.latency_samples()).sum(),
                |chain| chain.latency_samples(),
            )
        })
        .collect::<Vec<u32>>();
    let kinds = tracks.iter().map(|track| track.kind).collect::<Vec<_>>();
    let edges = sends
        .iter()
        .filter(|send| send.enabled)
        .map(|send| (send.source, send.destination))
        .chain(
            port_routes
                .iter()
                .filter(|route| route.enabled)
                .map(|route| (route.source_track, route.destination_track)),
        )
        .collect::<Vec<_>>();
    let order = crate::bus_stage::plan_track_order(&kinds, &edges)?;
    let mut inputs = vec![0_u32; tracks.len()];
    let mut outputs = vec![0_u32; tracks.len()];
    for &track_index in &order {
        let output_lag = inputs[track_index].saturating_add(chain_latencies[track_index]);
        outputs[track_index] = output_lag;
        for send in sends
            .iter()
            .filter(|send| send.enabled && send.source == track_index)
        {
            inputs[send.destination] = inputs[send.destination].max(output_lag);
        }
        for route in port_routes
            .iter()
            .filter(|route| route.enabled && route.source_track == track_index)
        {
            let source_track = &tracks[route.source_track];
            let source_lag = match route.source {
                RouteSource::TrackOutput { .. } => outputs[route.source_track],
                RouteSource::Stage { processor, .. } => inputs[route.source_track]
                    .saturating_add(chain_prefix_latency(source_track, processor + 1)),
            };
            let needed = match route.destination {
                RouteDestination::TrackInput => source_lag,
                RouteDestination::Stage { processor, .. } => source_lag.saturating_sub(
                    chain_prefix_latency(&tracks[route.destination_track], processor),
                ),
            };
            inputs[route.destination_track] = inputs[route.destination_track].max(needed);
        }
    }
    let master_input_lag = outputs
        .iter()
        .zip(tracks)
        .filter(|(_, track)| track.kind != TrackKind::Master)
        .map(|(lag, _)| *lag)
        .max()
        .unwrap_or(0);
    if let Some(master) = master {
        inputs[master] = master_input_lag;
        outputs[master] = master_input_lag.saturating_add(chain_latencies[master]);
    }
    Ok(LegacyRouteLatencyPlan {
        endpoint_lag: master.map(|master| outputs[master]),
        inputs,
        outputs,
        chain_latencies,
        master_input_lag,
    })
}

fn generate_click_buffer(frequency: f32, duration_secs: f32, sample_rate: u32) -> Vec<f32> {
    let num_samples = (duration_secs * sample_rate as f32) as usize;
    let mut buffer = Vec::with_capacity(num_samples * 2);
    for i in 0..num_samples {
        let t = i as f32 / sample_rate as f32;
        // A 0.5 ms attack and 6 ms exponential time constant reach -60 dB
        // in roughly 41 ms. Buffers are built off the audio thread.
        let envelope = (t / 0.0005).min(1.0) * (-t / 0.006).exp();
        let sample = (2.0 * std::f32::consts::PI * frequency * t).sin() * envelope;
        buffer.push(sample); // L
        buffer.push(sample); // R
    }
    buffer
}

/// Sandbox parameter metadata keyed by effect instance.
pub type PluginParameterMap =
    std::collections::HashMap<InstanceId, Vec<float_plugin_sandbox::SandboxParameterInfo>>;

/// Prebuilt Phase 0 RT graph. It performs no allocation, locking, lookup, or I/O.
pub struct CompiledGraph {
    clap_binaries: HashMap<InstanceId, ClapBinary>,
    generation: u64,
    parameter_revision: AtomicU64,
    static_rebuild_required_events: AtomicU64,
    #[cfg(debug_assertions)]
    stem_sources_selected: bool,
    last_rendered_timeline_sample: AtomicI64,
    transport_map: crate::transport_map::TransportMap,
    tracks: Vec<CompiledTrack>,
    sends: Vec<CompiledSend>,
    /// Sends with at least one plug-in bus endpoint.
    port_routes: Vec<CompiledPortRoute>,
    /// Track-level semantic graph and its fixed serial execution order.
    graph_ir: GraphIR,
    semantic_bundle: Option<SemanticProductionBundle>,
    /// Largest block handed to a sandboxed plug-in in one call.
    block_frames: usize,
    buffer_plan: BufferPlan,
    master: Option<usize>,
    master_meter: Arc<crate::metering::MasterMeter>,
    /// Nonfinite samples observed at the final render output before sanitization.
    output_nonfinite_samples_before_sanitization: AtomicU64,
    track_output_scratch: Vec<Vec<AtomicStereoSample>>,
    track_pre_fader_scratch: Vec<Vec<AtomicStereoSample>>,
    /// Post-fader track output before the track's direct-to-master PDC delay.
    track_send_output_scratch: Vec<Vec<AtomicStereoSample>>,
    /// Active PDC plan and its preallocated calculation workspace.
    latency_plan: LatencyPlan,
    warnings: Vec<GraphCompileWarning>,
    pub(crate) skipped_lanes: Vec<float_core::AutomationLane>,
    drop_audit: Arc<AtomicBool>,
    /// True once a render used the external RT event receiver whose upstream drops are opaque.
    external_rt_event_receiver_used: AtomicBool,
    pub(crate) tempo_map: TempoMap,
    pub(crate) meter_map: MeterMap,
    pub(crate) sample_rate: u32,
    pub(crate) loop_region: float_core::LoopRegion,
    note_chase_enabled: AtomicBool,
    /// Set while the transport is stopped: the timeline contributes nothing but
    /// instruments and effects keep running, so an auditioned note is heard and
    /// a tail rings out instead of being cut off.
    timeline_idle: AtomicBool,
    /// Set on the playing-to-idle edge until every timeline-owned MIDI release
    /// has entered its processor queue. Failed bounded-queue writes are retried.
    timeline_release_pending: AtomicBool,
    pub(crate) accent_click: Arc<Vec<f32>>,
    pub(crate) normal_click: Arc<Vec<f32>>,
    state_lease: Arc<crate::state_lease::StateLease>,
    lease_fallback_blocks: AtomicU64,
    /// Validated output and send sources, followed by per-track input sources.
    /// `0` means not copied; otherwise the source index in the actual active graph plus one.
    pdc_history_plan: Box<[AtomicUsize]>,
}

/// Result of copying fixed-PDC history into a graph at callback adoption.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PdcHistoryCopy {
    /// No adoption has requested a copy.
    #[default]
    NotAttempted,
    /// The pair is outside the explicit semantic Bus fader profile or its PDC is invalid.
    NotApplicable,
    /// A state lease or core worker was busy; nothing was written.
    Busy,
    /// Every validated delay line received the active history.
    Copied {
        /// Number of delay lines whose history was copied.
        delays: usize,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct TransportRenderContext {
    pub(crate) playing: bool,
    pub(crate) recording: bool,
    pub(crate) loop_enabled: bool,
    pub(crate) loop_start: u64,
    pub(crate) loop_end: u64,
    pub(crate) timeline_epoch: u64,
    pub(crate) transport_epoch: u64,
}

#[derive(Clone, Copy)]
struct BlockRenderContext<'a> {
    timeline_start: u64,
    render_frame_base: u64,
    frames: usize,
    offline: bool,
    transport: &'a SandboxTransportInfo,
    render_transport: TransportRenderContext,
    /// Whether this chunk ends its host callback. Native stages publish one
    /// packet per callback; a loop wrap only splits the content intervals.
    quantum_end: bool,
}

/// Position of a render chunk inside its host callback.
#[derive(Clone, Copy)]
struct CallbackQuantum {
    /// Callback-relative first frame of the chunk.
    offset: usize,
    /// Frames in the whole callback, or the chunk itself when it is not one.
    frames: usize,
}

#[derive(Clone, Copy)]
struct SourceRenderMode {
    idle: bool,
    offline: bool,
}

#[derive(Clone, Copy)]
struct SourceRenderTime {
    timeline_sample: i64,
    source_sample: i64,
    render_frame: u64,
}

#[derive(Clone, Copy)]
struct StagedSourceSampleContext<'a> {
    transport_map: &'a crate::transport_map::TransportMap,
    time: SourceRenderTime,
    frame_offset: usize,
    /// Frames of the chunk `frame_offset` belongs to.
    frames: usize,
    tempo: f64,
    note_chase_enabled: bool,
    mode: SourceRenderMode,
}

impl CompiledGraph {
    /// Returns a control-side snapshot of latency provenance and observed render coverage.
    ///
    /// Call only while this graph is quiescent or used for private offline rendering.
    /// The snapshot is not atomic with concurrent latency-plan updates.
    pub fn render_audit(&self) -> crate::RenderAuditSnapshot {
        let has_foreign = self
            .tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| !matches!(processor.processor, CompiledProcessorKind::BuiltIn(_)));
        let has_opaque_sanitizer = self
            .tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| processor.plugin_id == "float.preamp");
        let has_events = self.tracks.iter().any(|track| {
            !track.midi_notes.is_empty()
                || !track.midi_events.is_empty()
                || !track.automation.is_empty()
                || !track.track_automation.is_empty()
                || !track.external_midi_processors.is_empty()
        });
        let tracks = self
            .tracks
            .iter()
            .enumerate()
            .map(|(index, track)| {
                let mut prefix = 0_u32;
                let processors = track
                    .processors
                    .iter()
                    .map(|processor| {
                        let processor_prefix = prefix;
                        let raw = processor.latency_samples();
                        let bypassed = processor.is_bypassed();
                        prefix = prefix.saturating_add(if bypassed { 0 } else { raw });
                        serde_json::json!({
                            "instance": processor.instance_id.as_uuid().to_string(),
                            "plugin": processor.plugin_id,
                            "raw_latency": raw,
                            "bypassed": bypassed,
                            "prefix_latency": processor_prefix
                        })
                    })
                    .collect::<Vec<_>>();
                serde_json::json!({
                    "id": track.id.as_uuid().to_string(),
                    "kind": format!("{:?}", track.kind),
                    "input_lag": track.input_lag.load(Ordering::Acquire),
                    "output_lag": self.latency_plan.output_lags[index].load(Ordering::Acquire),
                    "chain_latency": track.chain_latency.load(Ordering::Acquire),
                    "direct_delay": track.main_output_delay.delay(),
                    "route_tap": track.route_tap.as_ref().map(|tap| serde_json::json!({
                        "pre_delay": tap.pre_delay.delay(),
                        "post_delay": tap.post_delay.delay()
                    })),
                    "processors": processors
                })
            })
            .collect::<Vec<_>>();
        let sends = self
            .sends
            .iter()
            .map(|send| {
                serde_json::json!({
                    "source": self.tracks[send.source].id.as_uuid().to_string(),
                    "destination": self.tracks[send.destination].id.as_uuid().to_string(),
                    "gain": send.gain,
                    "enabled": send.enabled,
                    "pre_fader": send.pre_fader,
                    "delay": send.delay.delay()
                })
            })
            .collect::<Vec<_>>();
        let port_routes = self
            .port_routes
            .iter()
            .map(|route| {
                serde_json::json!({
                    "source_track": self.tracks[route.source_track].id.as_uuid().to_string(),
                    "destination_track": self.tracks[route.destination_track].id.as_uuid().to_string(),
                    "source": format!("{:?}", route.source),
                    "destination": format!("{:?}", route.destination),
                    "gain": route.gain,
                    "enabled": route.enabled,
                    "delay": route.delay.delay()
                })
            })
            .collect::<Vec<_>>();
        let plan = serde_json::json!({
            "version": 1,
            "sample_rate": self.sample_rate,
            "quantum": self.block_frames,
            "tracks": tracks,
            "ordinary_sends": sends,
            "port_routes": port_routes,
            "edge_delays": self.graph_ir.edges.iter().filter_map(|edge| edge.send_index.map(|send_index| {
                serde_json::json!({
                    "source": self.tracks[edge.source].id.as_uuid().to_string(),
                    "destination": self.tracks[edge.destination].id.as_uuid().to_string(),
                    "delay": self.sends[send_index].delay.delay()
                })
            })).collect::<Vec<_>>()
        });
        let latency_plan_bytes = serde_json::to_vec(&plan).expect("latency plan is serializable");
        let latency_plan_hash = blake3::hash(&latency_plan_bytes).to_hex().to_string();
        let endpoint_lag_frames = if self.last_pdc_failure().is_some() {
            None
        } else if let Some(master) = self.master {
            Some(u64::from(
                self.latency_plan.output_lags[master].load(Ordering::Acquire),
            ))
        } else {
            self.tracks
                .iter()
                .enumerate()
                .filter(|(_, track)| track.kind != TrackKind::Master)
                .map(|(index, _)| {
                    u64::from(self.latency_plan.output_lags[index].load(Ordering::Acquire))
                })
                .max()
        };
        let missing_codes = [
            "plugin_unavailable",
            "plugin_instantiate_failed",
            "plugin_state_load_failed",
            "plugin_mixed_backend_chain_unsupported",
            "plugin_media_missing",
        ];
        let missing_plugins = self
            .warnings
            .iter()
            .filter(|warning| missing_codes.contains(&warning.code))
            .map(|warning| warning.instance_id)
            .collect::<std::collections::HashSet<_>>()
            .len() as u64;
        let nonfinite_samples = (!has_foreign && !has_opaque_sanitizer).then(|| {
            self.tracks
                .iter()
                .map(|track| {
                    track
                        .nonfinite_samples_before_sanitization
                        .load(Ordering::Relaxed)
                })
                .sum::<u64>()
                .saturating_add(
                    self.output_nonfinite_samples_before_sanitization
                        .load(Ordering::Relaxed),
                )
        });
        crate::RenderAuditSnapshot::from_graph(
            self.generation,
            self.sample_rate,
            endpoint_lag_frames,
            latency_plan_hash,
            latency_plan_bytes,
            nonfinite_samples,
            missing_plugins,
            (!has_foreign && missing_plugins == 0)
                .then(|| self.lease_fallback_blocks.load(Ordering::Relaxed)),
            (!has_foreign
                && !has_events
                && missing_plugins == 0
                && !self.external_rt_event_receiver_used.load(Ordering::Acquire))
            .then_some(0),
        )
    }

    /// Returns whether an active processor parameter can be touched without changing latency.
    pub fn automation_parameter_is_latency_safe(
        &self,
        instance: InstanceId,
        parameter: &str,
    ) -> bool {
        self.tracks
            .iter()
            .find_map(|track| {
                track
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == instance)
                    .map(|processor| !processor.parameter_affects_latency(parameter))
            })
            .unwrap_or(false)
    }

    /// Plug-in roles resolved by built-ins or the sandbox READY handshake.
    /// This control-side query never runs on the audio callback.
    pub(crate) fn resolved_plugin_roles(&self) -> Vec<(InstanceId, bool)> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .filter_map(|processor| {
                let instrument = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(plugin) => plugin.is_instrument(),
                    CompiledProcessorKind::SandboxGain(chain) => chain.is_instrument(),
                    _ => return None,
                };
                Some((processor.instance_id, instrument))
            })
            .collect()
    }

    /// Returns the negotiated bus layouts for every hosted sandbox instance.
    ///
    /// The descriptors are cloned on the control side; the audio callback never
    /// performs discovery or allocates metadata. Missing native descriptors are
    /// intentionally absent rather than represented as a guessed bus zero.
    pub fn plugin_bus_descriptors(&self) -> HashMap<InstanceId, PluginBusDescriptor> {
        self.tracks
            .iter()
            .flat_map(|track| track.processors.iter())
            .filter_map(|processor| {
                let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
                    return None;
                };
                let inputs = chain
                    .input_bus_descriptors()
                    .iter()
                    .map(plugin_bus_info)
                    .collect();
                let outputs = chain
                    .output_bus_descriptors()
                    .iter()
                    .map(plugin_bus_info)
                    .collect();
                Some((
                    processor.instance_id,
                    PluginBusDescriptor {
                        inputs,
                        outputs,
                        latency_samples: sandbox_latency(chain, self.block_frames),
                    },
                ))
            })
            .collect()
    }

    pub(crate) fn inherit_master_meter(&mut self, previous: &Self) {
        if self.sample_rate == previous.sample_rate {
            self.master_meter = Arc::clone(&previous.master_meter);
        }
    }

    /// Returns the monotonically increasing Service compilation generation.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn validate_publication_contract(&self) -> Result<(), GraphCompileError> {
        self.graph_ir.prepared.validate_semantics(self)?;
        if self.semantic_bundle != self.graph_ir.prepared.semantic_production {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        self.buffer_plan.validate(&BufferPlanValidationView {
            tracks: &self.tracks,
            sends: &self.sends,
            routes: &self.port_routes,
            serial_order: &self.graph_ir.serial_order,
            output: &self.track_output_scratch,
            pre_fader: &self.track_pre_fader_scratch,
            send_output: &self.track_send_output_scratch,
        })?;
        self.graph_ir.validate(self)
    }

    fn refresh_prepared_contract(&mut self) {
        let semantic = PreparedSemanticState::capture(self);
        self.graph_ir.capture_live_signatures(
            &self.tracks,
            &self.sends,
            &self.port_routes,
            semantic,
            self.semantic_bundle.clone(),
        );
    }

    #[cfg(test)]
    pub(crate) fn semantic_contract_for_test(&self) -> bool {
        self.semantic_bundle.is_some()
            && self.semantic_bundle == self.graph_ir.prepared.semantic_production
            && self.validate_publication_contract().is_ok()
    }

    #[cfg(test)]
    pub(crate) fn multi_track_fader_contract_for_test(&self) -> bool {
        self.semantic_contract_for_test()
            && self
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticMultiTrackFader)
    }

    #[cfg(test)]
    pub(crate) fn compressor_makeup_contract_for_test(&self) -> bool {
        self.semantic_contract_for_test()
            && self
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticCompressorMakeup)
    }

    #[cfg(test)]
    pub(crate) fn track_pan_contract_for_test(&self) -> bool {
        self.semantic_contract_for_test()
            && self
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticTrackPan)
    }

    #[cfg(test)]
    pub(crate) fn bus_fader_contract_for_test(&self) -> bool {
        self.semantic_contract_for_test()
            && self
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticBusFader)
    }

    #[cfg(test)]
    pub(crate) fn bus_pan_contract_for_test(&self) -> bool {
        self.semantic_contract_for_test()
            && self
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticBusPan)
    }

    #[cfg(test)]
    pub(crate) fn self_clap_contract_for_test(&self) -> bool {
        self.semantic_contract_for_test()
            && self
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticSelfClap)
    }

    #[cfg(test)]
    pub(crate) fn inline_clap_identity_for_test(
        &self,
        instance: InstanceId,
    ) -> Option<(usize, u32)> {
        self.tracks.iter().find_map(|track| {
            let chain = track.hosted_chain.as_ref()?;
            track
                .processors
                .iter()
                .any(|processor| {
                    processor.instance_id == instance
                        && matches!(&processor.processor, CompiledProcessorKind::Hosted { .. })
                })
                .then(|| (Arc::as_ptr(chain) as usize, chain.latency_samples()))
        })
    }

    #[cfg(test)]
    pub(crate) fn semantic_instance_latency_for_test(&self, instance: InstanceId) -> Option<u64> {
        self.semantic_bundle
            .as_ref()?
            .caps
            .get(&instance)?
            .output_latency_frames
            .get(&0)
            .copied()
    }

    #[cfg(test)]
    pub(crate) fn builtin_processor_identity_for_test(
        &self,
        instance: InstanceId,
    ) -> Option<usize> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find(|processor| processor.instance_id == instance)
            .and_then(|processor| match &processor.processor {
                CompiledProcessorKind::BuiltIn(processor) => Some(Arc::as_ptr(processor) as usize),
                _ => None,
            })
    }

    #[cfg(test)]
    pub(crate) fn prepared_contract_identity_for_test(&self) -> usize {
        std::ptr::addr_of!(self.graph_ir.prepared) as usize
    }

    #[cfg(test)]
    pub(crate) fn semantic_model_eq_for_test(&self, other: &Self) -> bool {
        self.semantic_bundle == other.semantic_bundle
    }

    #[cfg(test)]
    pub(crate) fn semantic_bytes_for_test(&self) -> Vec<u8> {
        format!("{:?}", self.semantic_bundle).into_bytes()
    }

    #[cfg(test)]
    pub(crate) fn latency_plan_bytes_for_test(&self) -> Vec<u8> {
        let load = |values: &[AtomicU32]| {
            values
                .iter()
                .map(|v| v.load(Ordering::Acquire))
                .collect::<Vec<_>>()
        };
        serde_json::to_vec(&(
            load(&self.latency_plan.output_lags),
            load(&self.latency_plan.candidates.input_lags),
            load(&self.latency_plan.candidates.output_lags),
            load(&self.latency_plan.candidates.chain_latencies),
            self.latency_plan.last_failure.load(Ordering::Acquire),
        ))
        .unwrap()
    }

    #[cfg(test)]
    pub(crate) fn corrupt_lowered_track_identity_for_test(&mut self) -> Option<TrackId> {
        let node = self.graph_ir.nodes.first_mut()?;
        let original = node.track_id;
        node.track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xdead));
        Some(original)
    }

    #[cfg(test)]
    pub(crate) fn corrupt_prepared_schedule_for_test(&mut self) {
        if let Some(first) = self.graph_ir.serial_order.first_mut() {
            *first = usize::MAX;
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_scratch_dimensions_for_test(&mut self) {
        if let Some(track) = self.track_output_scratch.first_mut() {
            track.pop();
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_scratch_plan_for_test(&mut self) {
        let index = self.buffer_plan.scratch_slots.len();
        if let Some(slot) = self.buffer_plan.scratch_slots.first_mut() {
            slot.physical_index = index;
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_generation_for_test(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    #[cfg(test)]
    pub(crate) fn corrupt_latency_contract_for_test(&mut self) {
        if let Some(track) = self.tracks.first() {
            track.input_lag.fetch_add(1, Ordering::AcqRel);
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_semantic_latency_snapshot_for_test(&mut self) {
        if let Some(bundle) = &mut self.semantic_bundle {
            bundle.latency.final_output_lag_frames =
                bundle.latency.final_output_lag_frames.saturating_add(1);
        }
    }

    #[cfg(test)]
    pub(crate) fn corrupt_event_mapping_contract_for_test(&mut self) {
        if let Some(track) = self.tracks.first_mut() {
            track.instrument_processors.push(usize::MAX);
        }
    }

    #[cfg(all(test, feature = "test-builtin-state-observation"))]
    pub(crate) fn builtin_compressor_state_words_for_test(
        &self,
        instance: InstanceId,
    ) -> Option<[u64; 8]> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find(|processor| processor.instance_id == instance)
            .and_then(|processor| match &processor.processor {
                CompiledProcessorKind::BuiltIn(plugin) => match plugin.as_ref() {
                    RtPluginProcessor::Compressor(comp) => Some(comp.state_words_for_test()),
                    _ => None,
                },
                _ => None,
            })
    }

    /// Returns the exact retained sandbox chain for non-RT integration tests.
    #[cfg(feature = "test-activation-publisher")]
    pub fn sandbox_chain_for_test(&self, instance: InstanceId) -> Option<Arc<SandboxGainChain>> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find(|processor| processor.instance_id == instance)
            .and_then(|processor| match &processor.processor {
                CompiledProcessorKind::SandboxGain(chain) => Some(Arc::clone(chain)),
                _ => None,
            })
    }

    /// Returns the submitted sandbox input sequence for deterministic quiescence tests.
    #[doc(hidden)]
    pub fn sandbox_submission_sequence_for_test(&self, instance: InstanceId) -> Option<u64> {
        self.sandbox_ref_for_test(instance)
            .map(SandboxGainChain::input_submission_sequence_for_test)
    }

    /// Observes the real helper completion watermark without consuming its output.
    #[doc(hidden)]
    pub fn sandbox_submission_completed_for_test(&self, instance: InstanceId) -> Option<bool> {
        self.sandbox_ref_for_test(instance)
            .map(SandboxGainChain::input_submission_completed_for_test)
    }

    pub(crate) fn sandbox_ref_for_test(&self, instance: InstanceId) -> Option<&SandboxGainChain> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find(|processor| processor.instance_id == instance)
            .and_then(|processor| match &processor.processor {
                CompiledProcessorKind::SandboxGain(chain) => Some(chain.as_ref()),
                _ => None,
            })
    }

    /// Returns the control-side parameter revision observed by the RT processor.
    pub(crate) fn parameter_revision(&self) -> u64 {
        self.parameter_revision.load(Ordering::Acquire)
    }

    /// Number of processor mutation events rejected by the static semantic profile.
    pub fn static_rebuild_required_event_count(&self) -> u64 {
        self.static_rebuild_required_events.load(Ordering::Acquire)
    }

    /// Applies only the effect parameters named by the committed command batch.
    ///
    /// This avoids re-sending every parameter in every plug-in whenever one knob changes.
    pub(crate) fn update_effect_parameters(&self, updates: &[(InstanceId, String, f64)]) -> bool {
        if self.semantic_bundle.is_some() && !updates.is_empty() {
            return false;
        }
        for (instance, parameter, value) in updates {
            let Some((track, processor)) = self.tracks.iter().find_map(|track| {
                track
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == *instance)
                    .map(|processor| (track, processor))
            }) else {
                return false;
            };
            if !processor.set_parameter_rt(track.hosted_chain.as_deref(), parameter, *value, 0) {
                return false;
            }
        }
        if !updates.is_empty() {
            self.resolve_pdc();
            self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        }
        true
    }

    /// Resolves an edit to a live RT target without writing processors or queues.
    pub(crate) fn queued_parameter_target(
        &self,
        instance: InstanceId,
        parameter: &str,
    ) -> Option<crate::event::RtPluginParameter> {
        use crate::event::RtPluginParameter;
        if self.semantic_bundle.is_some() {
            return None;
        }
        let processor = self
            .tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find(|processor| processor.instance_id == instance)?;
        match &processor.processor {
            CompiledProcessorKind::BuiltIn(plugin) => {
                plugin
                    .parameters()
                    .iter()
                    .find(|metadata| metadata.id == parameter)?;
                RtPluginParameter::from_builtin_id(parameter)
            }
            CompiledProcessorKind::Hosted { kind, .. } => kind
                .parameter_id(parameter)
                .map(RtPluginParameter::ClapParamId),
            CompiledProcessorKind::SandboxGain(chain) => {
                if chain.is_clap_child() {
                    return external_clap_parameter_id(parameter)
                        .map(RtPluginParameter::ClapParamId);
                }
                let id = if parameter == "gain" {
                    0
                } else {
                    parameter
                        .strip_prefix("vst3:")
                        .or_else(|| parameter.strip_prefix("au:"))
                        .unwrap_or(parameter)
                        .parse()
                        .ok()?
                };
                Some(
                    if chain.plugin_parameters().iter().any(|p| {
                        p.id == id
                            && p.value_domain == float_plugin_sandbox::SandboxParameterDomain::Plain
                    }) {
                        RtPluginParameter::AuParamId(id)
                    } else {
                        RtPluginParameter::Vst3ParamId(id)
                    },
                )
            }
        }
    }

    pub(crate) fn can_set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        if self.semantic_bundle.is_some() && !updates.is_empty() {
            return false;
        }
        updates.iter().all(|(instance, _)| {
            self.tracks.iter().any(|track| {
                track.hosted_chain.is_none()
                    && track
                        .processors
                        .iter()
                        .any(|processor| processor.instance_id == *instance)
            })
        })
    }

    /// Toggles effect bypass in place, without rebuilding or republishing the graph.
    ///
    /// Returns false when any target has no bypassable processor in this graph — a
    /// hosted CLAP chain, or a backend whose disabled effects are not instantiated —
    /// so the caller can fall back to a full recompile.
    pub(crate) fn set_effect_enabled(&self, updates: &[(InstanceId, bool)]) -> bool {
        if self.semantic_bundle.is_some() && !updates.is_empty() {
            return false;
        }
        for (instance, enabled) in updates {
            let Some((track, processor)) = self.tracks.iter().find_map(|track| {
                track
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == *instance)
                    .map(|processor| (track, processor))
            }) else {
                return false;
            };
            if track.hosted_chain.is_some() {
                return false;
            }
            processor.set_bypassed(!enabled);
        }
        if !updates.is_empty() {
            self.resolve_pdc();
            self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        }
        true
    }

    /// Collects this graph's built-in processors so the next compile can adopt them.
    ///
    /// `live_project` must be the committed project these processors are rendering.
    /// Its parameters are what they currently hold, so the pool can offer each
    /// processor only to a compile that would write those same values back — see
    /// [`BuiltinProcessorPool`].
    pub fn builtin_processor_pool(&self, live_project: &Project) -> BuiltinProcessorPool {
        let bus_fader = self.semantic_bundle.as_ref().is_some_and(|bundle| {
            matches!(
                bundle.profile,
                CompileProfile::SemanticBusFader
                    | CompileProfile::SemanticBusPan
                    | CompileProfile::SemanticMusicMaking
            )
        });
        let mut live_params = HashMap::new();
        let mut live_media = HashMap::new();
        let mut live_programs = HashMap::new();
        for track in live_project.tracks() {
            for effect in track.chain().iter() {
                live_media.insert(effect.id(), effect.media_slots().to_vec());
                // A state blob and an automation lane both drive parameters that the
                // project's map does not describe, so what the processor holds cannot
                // be predicted from it.
                let automated = has_active_plugin_automation(track, effect.id());
                let predictable = effect.state_ref().is_none() && !automated;
                live_params.insert(effect.id(), predictable.then(|| effect.params().clone()));
                if bus_fader && automated && effect.state_ref().is_none() {
                    live_programs.insert(
                        effect.id(),
                        (
                            effect.clone(),
                            active_plugin_lanes(track, effect.id())
                                .cloned()
                                .collect::<Vec<_>>(),
                        ),
                    );
                }
            }
        }
        let mut entries = HashMap::new();
        for track in &self.tracks {
            for (index, processor) in track.processors.iter().enumerate() {
                if let CompiledProcessorKind::BuiltIn(builtin) = &processor.processor
                    && !processor.previewed.load(Ordering::Acquire)
                {
                    // Only lanes this graph accepted and renders from its own program,
                    // never from a touch or latch value, describe the live writes.
                    let automated =
                        live_programs
                            .remove(&processor.instance_id)
                            .and_then(|(effect, lanes)| {
                                let lanes_compiled = track
                                    .automation
                                    .iter()
                                    .filter(|lane| lane.processor == index)
                                    .map(|lane| {
                                        (lane.values.write_state.load(Ordering::Acquire) == 0).then(
                                            || (lane.parameter.clone(), lane.values.points.clone()),
                                        )
                                    })
                                    .collect::<Option<Vec<_>>>()?;
                                Some(AutomatedBuiltinProgram {
                                    effect,
                                    lanes,
                                    tempo_map: live_project.meta().tempo_map().clone(),
                                    accepted: lanes_compiled,
                                })
                            });
                    entries.insert(
                        processor.instance_id,
                        PooledProcessor {
                            bypass_delay: processor.bypass_delay.clone(),
                            plugin_id: processor.plugin_id.clone(),
                            sample_rate: self.sample_rate,
                            automated,
                            live_params: live_params
                                .remove(&processor.instance_id)
                                .unwrap_or_default(),
                            media_slots: live_media
                                .remove(&processor.instance_id)
                                .unwrap_or_default(),
                            processor: Arc::clone(builtin),
                            timeline_midi_ledger: processor
                                .timeline_midi_ledger
                                .as_ref()
                                .map(Arc::clone),
                        },
                    );
                }
            }
        }
        let mut foreign = HashMap::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && let Some(effect) = live_project
                        .tracks()
                        .iter()
                        .flat_map(|track| track.chain())
                        .find(|effect| effect.id() == processor.instance_id)
                {
                    foreign.insert(
                        processor.instance_id,
                        PooledForeignProcessor {
                            clap_lanes: if chain.is_clap_child() {
                                live_project.tracks().iter().flat_map(|t| t.automation()).filter(|lane| {
                                    !self.skipped_lanes.contains(lane) && matches!(lane.target(), AutomationTarget::Plugin {instance_id, ..} if *instance_id == processor.instance_id)
                                }).cloned().collect()
                            } else {Vec::new()},
                            clap_binary: self.clap_binaries.get(&processor.instance_id).cloned(),
                            bypass_delay: processor.bypass_delay.clone(),
                            stage: track.staged.as_ref().and_then(|staged| {
                                staged.segments.iter().find_map(|segment| match segment {
                                    StageSegment::Foreign(stage)
                                        if track.processors[stage.processor].instance_id
                                            == processor.instance_id =>
                                    {
                                        Some(Arc::clone(stage))
                                    }
                                    _ => None,
                                })
                            }),
                            effect: effect.clone(),
                            sample_rate: self.sample_rate,
                            processor: Arc::clone(chain),
                            timeline_midi_ledger: processor
                                .timeline_midi_ledger
                                .as_ref()
                                .map(Arc::clone)
                                .expect("foreign MIDI processors have a timeline ledger"),
                        },
                    );
                }
            }
        }
        let mut hosted = HashMap::new();
        if self.semantic_bundle.as_ref().is_some_and(|bundle| {
            matches!(
                bundle.profile,
                CompileProfile::SemanticSelfClap | CompileProfile::SemanticMusicMaking
            )
        }) {
            for compiled in &self.tracks {
                if let (Some(chain), Some(track)) = (
                    compiled.hosted_chain.as_ref(),
                    live_project
                        .tracks()
                        .iter()
                        .find(|track| track.id() == compiled.id),
                ) {
                    hosted.insert(
                        compiled.id,
                        PooledHostedChain {
                            effects: track.chain().to_vec(),
                            kind: track.kind(),
                            sample_rate: self.sample_rate,
                            chain: Arc::clone(chain),
                        },
                    );
                }
            }
        }
        let clip_readers = self
            .tracks
            .iter()
            .flat_map(|track| &track.clips)
            .filter(|clip| clip.musical_cycle.is_none())
            .filter_map(|clip| {
                clip.cursor.as_ref().map(|cursor| {
                    (
                        clip.id,
                        PooledClipReader {
                            buffer: clip.buffer.clone(),
                            cursor: cursor.clone(),
                            timeline_start: clip.timeline_start,
                            timeline_len: clip.timeline_len,
                            source_start: clip.source_start,
                            source_len: clip.source_len,
                            reversed: clip.reversed.load(Ordering::Acquire),
                            looped: clip.looped,
                            loop_phase: clip.loop_phase,
                        },
                    )
                })
            })
            .collect();
        let sample = self.last_rendered_timeline_sample.load(Ordering::Acquire);
        BuiltinProcessorPool {
            state_lease: Arc::clone(&self.state_lease),
            entries,
            foreign,
            hosted,
            clip_readers,
            transport_sample: (sample != i64::MIN).then_some(sample),
            track_delays: self
                .tracks
                .iter()
                .map(|track| (track.id, track.compensated_delay.load(Ordering::Acquire)))
                .collect(),
            allow_foreign_mutable_updates: false,
            lane_edits: Default::default(),
            live_clap_history: Default::default(),
            propose_clap_updates: false,
            attempt_local_clap_starts: Default::default(),
            offline_start_failures: HashMap::new(),
        }
    }

    /// Returns bypass and offline loading warnings for this graph.
    pub fn warnings(&self) -> &[GraphCompileWarning] {
        &self.warnings
    }

    // Include bypassed and non-target children too: compilation can start
    // them even though this stem will never process them.
    pub(crate) fn close_offline_clap(&self) {
        for processor in self.tracks.iter().flat_map(|t| &t.processors) {
            if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                && chain.is_clap_child()
            {
                chain.shutdown_child();
            }
        }
    }

    // Reset and warmup must agree: a sandbox without a processing block never
    // consumes the MIDI queued by reset. Continuous bypass still runs the child.
    fn offline_render_processors(
        &self,
        master_sum_target: Option<usize>,
    ) -> impl Iterator<Item = &CompiledProcessor> {
        self.tracks
            .iter()
            .enumerate()
            .filter(move |(index, _)| {
                self.track_reaches_master_target(*index, master_sum_target, self.tracks.len())
            })
            .flat_map(|(_, track)| &track.processors)
            .filter(|processor| {
                !matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
                    || !processor.is_bypassed()
                    || processor.bypass_delay.is_some()
            })
    }

    /// Let a released lane settle on its explicit value during the warmup, not
    /// in the first exported block.
    pub(crate) fn drain_offline_native_restores(&self) {
        for track in &self.tracks {
            let epoch = track.native_automation_epoch.load(Ordering::Acquire);
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && !chain.is_clap_child()
                {
                    chain.drain_native_restores(epoch);
                }
            }
        }
    }

    // Match set_offline_source_end: even a future CC adds a reset to the chase.
    pub(crate) fn program_pool(
        &mut self,
        project: &Project,
        target: Option<usize>,
        range: std::ops::Range<i64>,
    ) -> Option<BuiltinProcessorPool> {
        let mut pool = None;
        for index in 0..self.tracks.len() {
            let events = &mut self.tracks[index].midi_events;
            events.truncate(events.partition_point(|e| e.sample < range.end));
            let track = &self.tracks[index];
            for &i in &track.external_midi_processors {
                let p = &track.processors[i];
                let Some(ledger) = &p.timeline_midi_ledger else {
                    continue;
                };
                let mut stale = ledger.selection.load(Ordering::Relaxed);
                if stale == 0
                    || p.control_only_bypass()
                    || !self.track_reaches_master_target(index, target, self.tracks.len())
                {
                    continue;
                }
                let sample = range.start - i64::from(track.input_lag.load(Ordering::Relaxed));
                let mut overwrite = |channel, kind| {
                    let bit = selection_bit(channel, kind);
                    // A PC before the bank is overwritten can latch the old bank.
                    let pc = matches!(kind, MidiEventKind::ProgramChange { .. });
                    stale &= !bit;
                    if pc && stale & (6 * bit) != 0 {
                        stale |= bit;
                    }
                };
                track.for_each_controller_chase(sample, &mut overwrite);
                for event in track.midi_events_at(sample) {
                    if event.event_at(sample) {
                        overwrite(event.channel, event.kind);
                    }
                }
                if stale != 0 {
                    let pool = pool.get_or_insert_with(|| self.builtin_processor_pool(project));
                    pool.foreign.remove(&p.instance_id);
                }
            }
        }
        pool.map(|p| p.with_offline_start_failures(self))
    }

    /// Isolated foreign processors for control-side offline preparation.
    pub(crate) fn offline_processors(
        &self,
        master_sum_target: Option<usize>,
    ) -> Vec<(InstanceId, Arc<SandboxGainChain>)> {
        self.offline_render_processors(master_sum_target)
            .filter_map(|processor| match &processor.processor {
                CompiledProcessorKind::SandboxGain(chain) => {
                    Some((processor.instance_id, Arc::clone(chain)))
                }
                _ => None,
            })
            .collect()
    }

    /// Finds a sandbox whose child reports another latency than this graph uses.
    ///
    /// Such a stage withholds its output, because its FIFOs and delay
    /// compensation were built for the old value.
    pub(crate) fn offline_latency_change(
        &self,
        master_sum_target: Option<usize>,
    ) -> Option<InstanceId> {
        self.tracks
            .iter()
            .enumerate()
            .filter(|(index, _)| {
                self.track_reaches_master_target(*index, master_sum_target, self.tracks.len())
            })
            .flat_map(|(_, track)| &track.processors)
            .find(|processor| {
                !processor.is_bypassed()
                    && matches!(&processor.processor, CompiledProcessorKind::SandboxGain(chain)
                        if sandbox_latency(chain, self.block_frames) != processor.latency_samples())
            })
            .map(|processor| processor.instance_id)
    }

    /// Finalizes the warnings exposed by a project render, after all rebuilds.
    pub(crate) fn finish_offline_render_warnings(
        &mut self,
        instances: &[InstanceId],
        export: bool,
    ) {
        // Preview warnings feed measure_mix. Only export mode notes for children
        // already carrying a load note so strict readiness is unchanged.
        self.warnings.retain(|warning| {
            !matches!(
                warning.code,
                "plugin_offline_render_unsupported" | "plugin_offline_render_mode_unverified"
            ) || (export && instances.contains(&warning.instance_id))
        });
        self.warnings
            .extend(instances.iter().map(|instance_id| GraphCompileWarning {
                code: "plugin_load_readiness_unverified",
                instance_id: *instance_id,
            }));
    }

    /// Applies graph-shape-invariant project parameters through RT-safe atomics.
    pub(crate) fn update_parameters(&self, project: &Project) -> bool {
        if self
            .semantic_bundle
            .as_ref()
            .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticSelfClap)
        {
            return false;
        }
        if self.tracks.len() != project.tracks().len()
            || self
                .tracks
                .iter()
                .zip(project.tracks())
                .any(|(compiled, track)| {
                    compiled.group_bus != group_destination(project, track.id())
                })
        {
            return false;
        }
        let solo_plan = SoloPlan::new(project);
        for (compiled, track) in self.tracks.iter().zip(project.tracks()) {
            if compiled.id != track.id() || compiled.clips.len() != track.clips().len() {
                return false;
            }
            compiled
                .gain_db_bits
                .store(track.volume().get().to_bits(), Ordering::Release);
            compiled
                .pan_bits
                .store(track.pan().get().to_bits(), Ordering::Release);
            let mix_changed = track.volume().get()
                != f64::from_bits(compiled.current_gain_db_bits.load(Ordering::Acquire))
                || track.pan().get()
                    != f64::from_bits(compiled.current_pan_bits.load(Ordering::Acquire));
            compiled.mix_ramp_remaining.store(
                if mix_changed {
                    mix_ramp_samples(compiled.sample_rate)
                } else {
                    0
                },
                Ordering::Release,
            );
            compiled.mute.store(track.mute(), Ordering::Release);
            compiled
                .audible_by_solo
                .store(solo_plan.output_audible(track), Ordering::Release);
            compiled
                .send_by_solo
                .store(solo_plan.send_audible(track), Ordering::Release);
            for (compiled_clip, clip) in compiled.clips.iter().zip(track.clips()) {
                if compiled_clip.id != clip.id {
                    return false;
                }
                compiled_clip
                    .gain_bits
                    .store(db_to_gain(clip.gain.get()).to_bits(), Ordering::Release);
                compiled_clip.muted.store(clip.muted, Ordering::Release);
                compiled_clip
                    .reversed
                    .store(clip.reversed, Ordering::Release);
            }
            for compiled_note in &compiled.midi_notes {
                if let Some(clip) = track.clips().iter().find(|c| c.id == compiled_note.clip_id) {
                    compiled_note.muted.store(clip.muted, Ordering::Release);
                }
            }
            for compiled_event in &compiled.midi_events {
                if let Some(clip) = track
                    .clips()
                    .iter()
                    .find(|c| c.id == compiled_event.clip_id)
                {
                    compiled_event.muted.store(clip.muted, Ordering::Release);
                }
            }
            for effect in track.chain() {
                let Some(processor) = compiled
                    .processors
                    .iter()
                    .find(|processor| processor.instance_id == effect.id())
                else {
                    // An enabled effect with neither a processor nor a degrade warning
                    // means this graph no longer matches the project shape.
                    if effect.enabled()
                        && !self
                            .warnings
                            .iter()
                            .any(|warning| warning.instance_id == effect.id())
                    {
                        return false;
                    }
                    continue;
                };
                processor.set_bypassed(!effect.enabled());
                for (parameter, value) in effect.params() {
                    if !processor.set_parameter_rt(
                        compiled.hosted_chain.as_deref(),
                        parameter,
                        *value,
                        0,
                    ) {
                        return false;
                    }
                }
            }
        }
        self.resolve_pdc();
        self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        true
    }

    /// Returns whether track/clip mix values can be copied without rebuilding this graph.
    ///
    /// This deliberately checks only the structure needed by mix updates. Callers must
    /// classify the CommandBus edit as a mix-only transaction before using this guard.
    pub(crate) fn can_update_mix_parameters(&self, project: &Project) -> bool {
        self.tracks.len() == project.tracks().len()
            && self
                .tracks
                .iter()
                .zip(project.tracks())
                .all(|(compiled, track)| {
                    let audio_clips = track
                        .clips()
                        .iter()
                        .filter(|clip| matches!(&clip.content, ClipContent::Audio(_)));
                    compiled.id == track.id()
                        && compiled.kind == track.kind()
                        && compiled.group_bus == group_destination(project, track.id())
                        && compiled.clips.len()
                            == track
                                .clips()
                                .iter()
                                .filter(|clip| matches!(&clip.content, ClipContent::Audio(_)))
                                .count()
                        && compiled
                            .clips
                            .iter()
                            .zip(audio_clips)
                            .all(|(compiled_clip, clip)| compiled_clip.id == clip.id)
                })
    }

    /// Applies only track/clip mix values, leaving every plug-in parameter queue untouched.
    ///
    /// The complete graph shape is checked before the first atomic write, so a failed
    /// preflight cannot leave a partially updated live graph.
    pub(crate) fn update_mix_parameters(&self, project: &Project) -> bool {
        if !self.can_update_mix_parameters(project) {
            return false;
        }
        let solo_plan = SoloPlan::new(project);
        for (compiled, track) in self.tracks.iter().zip(project.tracks()) {
            compiled
                .gain_db_bits
                .store(track.volume().get().to_bits(), Ordering::Release);
            compiled
                .pan_bits
                .store(track.pan().get().to_bits(), Ordering::Release);
            let mix_changed = track.volume().get()
                != f64::from_bits(compiled.current_gain_db_bits.load(Ordering::Acquire))
                || track.pan().get()
                    != f64::from_bits(compiled.current_pan_bits.load(Ordering::Acquire));
            compiled.mix_ramp_remaining.store(
                if mix_changed {
                    mix_ramp_samples(compiled.sample_rate)
                } else {
                    0
                },
                Ordering::Release,
            );
            compiled.mute.store(track.mute(), Ordering::Release);
            compiled
                .audible_by_solo
                .store(solo_plan.output_audible(track), Ordering::Release);
            compiled
                .send_by_solo
                .store(solo_plan.send_audible(track), Ordering::Release);
            for (compiled_clip, clip) in compiled.clips.iter().zip(
                track
                    .clips()
                    .iter()
                    .filter(|clip| matches!(&clip.content, ClipContent::Audio(_))),
            ) {
                compiled_clip
                    .gain_bits
                    .store(db_to_gain(clip.gain.get()).to_bits(), Ordering::Release);
            }
        }
        self.parameter_revision.fetch_add(1, Ordering::AcqRel);
        true
    }

    #[cfg(test)]
    pub(crate) fn track_mix_gain_for_test(&self, track_id: TrackId) -> Option<f64> {
        self.tracks
            .iter()
            .find(|track| track.id == track_id)
            .map(|track| f64::from_bits(track.gain_db_bits.load(Ordering::Acquire)))
    }

    /// Updates one live track target without touching project state or graph shape.
    pub(crate) fn preview_track_param(
        &self,
        track_id: TrackId,
        value: &float_core::TrackParam,
    ) -> bool {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return false;
        };
        match value {
            float_core::TrackParam::Volume(volume) => track
                .gain_db_bits
                .store(volume.get().to_bits(), Ordering::Release),
            float_core::TrackParam::Pan(pan) => {
                track.pan_bits.store(pan.get().to_bits(), Ordering::Release)
            }
            float_core::TrackParam::Mute(mute) => track.mute.store(*mute, Ordering::Release),
            float_core::TrackParam::Solo(_) | float_core::TrackParam::PitchBendRange(_) => {
                return false;
            }
        }
        if matches!(
            value,
            float_core::TrackParam::Volume(_) | float_core::TrackParam::Pan(_)
        ) {
            track
                .mix_ramp_remaining
                .store(mix_ramp_samples(track.sample_rate), Ordering::Release);
        }
        true
    }

    /// Compare the pinned resolver decision and reject a file change during preparation.
    pub(crate) fn matches_clap_replacement_binary(
        &self,
        instance: InstanceId,
        expected: &ClapBinary,
    ) -> bool {
        let Some((path, Some(modified))) = self.clap_binaries.get(&instance) else {
            return false;
        };
        self.clap_binaries.get(&instance) == Some(expected)
            && std::fs::metadata(path).and_then(|m| m.modified()).ok() == Some(*modified)
    }

    /// Polls non-RT sandbox process state and returns health for UI/API surfacing.
    pub fn plugin_health(&self) -> Vec<PluginHealthSnapshot> {
        let mut health = Vec::new();
        for warning in &self.warnings {
            if matches!(
                warning.code,
                "plugin_unavailable" | "plugin_instantiate_failed" | "plugin_state_load_failed"
            ) || (warning.code == "plugin_parameter_invalid"
                && self.clap_binaries.contains_key(&warning.instance_id))
            {
                health.push(PluginHealthSnapshot {
                    instance_id: warning.instance_id,
                    health: PluginHealth::Unavailable,
                    #[cfg(target_os = "linux")]
                    transport_locked: None,
                    reason: Some(warning.code.to_owned()),
                    latency_clamped: false,
                    raw_latency: 0,
                    underruns: 0,
                    latency_replan_required: false,
                });
            }
        }
        let mut latency_updates = Vec::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                    let health_state = chain.poll_health();
                    let is_clamped = chain.is_latency_clamped();
                    let raw_lat = chain.raw_latency_samples();
                    health.push(PluginHealthSnapshot {
                        instance_id: processor.instance_id,
                        health: health_state,
                        reason: match health_state {
                            PluginHealth::Available
                                if chain.is_clap_child()
                                    && track.automation.iter().any(|lane| {
                                        track.processors[lane.processor].instance_id
                                            == processor.instance_id
                                            && !external_clap_parameter_id(&lane.parameter)
                                                .is_some_and(|id| {
                                                    chain.clap_lane_is_valid(
                                                        id,
                                                        lane.values.points.iter().map(|p| p.value),
                                                    )
                                                })
                                    }) =>
                            {
                                Some("plugin_automation_unavailable".to_owned())
                            }
                            PluginHealth::Available
                                if chain.is_clap_child() && chain.clap_delivery_failed() =>
                            {
                                Some("plugin_parameter_delivery_failed".to_owned())
                            }
                            // Last: a skipped lane must not hide a delivery failure.
                            PluginHealth::Available
                                if self.skipped_lanes.iter().any(|lane| {
                                    matches!(lane.target(), AutomationTarget::Plugin { instance_id, .. }
                                        if *instance_id == processor.instance_id)
                                }) =>
                            {
                                Some("plugin_automation_skipped".to_owned())
                            }
                            PluginHealth::Available => None,
                            PluginHealth::BypassedUnhealthy => {
                                Some("plugin_heartbeat_stale".to_owned())
                            }
                            PluginHealth::Crashed => Some("plugin_child_exited_or_hung".to_owned()),
                            PluginHealth::IntentionallyClosed => {
                                Some("plugin_intentionally_closed".to_owned())
                            }
                            PluginHealth::Unavailable => Some("plugin_unavailable".to_owned()),
                        },
                        latency_clamped: is_clamped,
                        raw_latency: raw_lat,
                        #[cfg(target_os = "linux")]
                        transport_locked: Some(chain.transport_locked()),
                        underruns: chain.underrun_count(),
                        latency_replan_required: false,
                    });
                    let current_lat = processor.latency_samples.load(Ordering::Acquire);
                    let dynamic_lat = sandbox_latency(chain, self.block_frames);
                    if current_lat != dynamic_lat {
                        if self.semantic_bundle.is_some() {
                            // The prepared semantic plan is immutable; an in-place
                            // update could only be rolled back. Ask for a re-plan.
                            if let Some(snapshot) = health.last_mut() {
                                snapshot.latency_replan_required = true;
                            }
                        } else {
                            latency_updates.push((processor, dynamic_lat));
                        }
                    }
                }
            }
        }
        if !latency_updates.is_empty()
            && let Some(_lease) = self.try_state_lease()
        {
            let mut old_latencies = Vec::with_capacity(latency_updates.len());
            for (processor, dynamic_lat) in latency_updates {
                let old = processor.latency_samples.load(Ordering::Acquire);
                old_latencies.push((processor, old));
                processor
                    .latency_samples
                    .store(dynamic_lat, Ordering::Release);
            }
            if self.resolve_pdc_checked().is_err() {
                for (processor, old) in old_latencies {
                    processor.latency_samples.store(old, Ordering::Release);
                }
            }
        }
        health
    }

    /// Whether `instance` is a bypassed processor that Music keeps running with
    /// its wet output discarded (a fixed-latency dry path renders instead).
    /// Legacy never runs such a processor, so its failures are not render failures.
    pub(crate) fn processor_output_discarded(&self, instance: InstanceId) -> bool {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| {
                processor.instance_id == instance
                    && processor.is_bypassed()
                    && processor.bypass_delay.is_some()
            })
    }

    /// Moves one sandbox's published dynamic latency for latency re-plan tests.
    #[doc(hidden)]
    pub fn add_sandbox_child_delay_for_test(&self, instance_id: InstanceId, frames: u32) -> bool {
        for track in &self.tracks {
            for processor in &track.processors {
                if processor.instance_id == instance_id
                    && let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                {
                    chain.add_child_delay_for_test(frames);
                    return true;
                }
            }
        }
        false
    }

    /// Kills one sandbox child process for crash-containment regression tests.
    #[doc(hidden)]
    pub fn kill_sandbox_child_for_test(&self, instance_id: InstanceId) -> bool {
        for track in &self.tracks {
            for processor in &track.processors {
                if processor.instance_id == instance_id
                    && let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                {
                    chain.kill_child_for_test();
                    return true;
                }
            }
        }
        false
    }

    /// Re-calculates and updates delay compensation offsets for all tracks.
    pub fn resolve_pdc(&self) {
        let _ = self.resolve_pdc_checked();
    }

    /// Returns the most recent failed dynamic PDC candidate, if any.
    ///
    /// The legacy void resolver records capacity failures here so callers cannot
    /// mistake a rejected candidate for a successfully published delay plan.
    pub fn last_pdc_failure(&self) -> Option<GraphCompileError> {
        let packed = self.latency_plan.last_failure.load(Ordering::Acquire);
        (packed != 0).then_some(GraphCompileError::PdcCapacityExceeded {
            required_frames: (packed >> 32) as u32,
            capacity_frames: packed as u32,
        })
    }

    /// Returns the compiled input and output latency for a track.
    ///
    /// The values are read from the published PDC plan and are intended for
    /// diagnostics and integration assertions; reading them never changes the plan.
    pub fn track_latency_plan(&self, track_id: TrackId) -> Option<(u32, u32)> {
        let index = self.tracks.iter().position(|track| track.id == track_id)?;
        Some((
            self.tracks[index].input_lag.load(Ordering::Acquire),
            self.latency_plan.output_lags[index].load(Ordering::Acquire),
        ))
    }

    #[cfg(test)]
    pub(crate) fn inject_reported_latency_for_test(
        &self,
        instance: InstanceId,
        frames: u32,
    ) -> bool {
        for track in &self.tracks {
            for processor in &track.processors {
                if processor.instance_id == instance {
                    processor.latency_samples.store(frames, Ordering::Release);
                    return self.resolve_pdc_checked().is_err();
                }
            }
        }
        false
    }

    /// Recalculates the active delay plan and reports capacity failures.
    ///
    /// On error, the previously published track and route delays remain active.
    pub fn resolve_pdc_checked(&self) -> Result<(), GraphCompileError> {
        if let Some(bundle) = &self.semantic_bundle {
            for track in &self.tracks {
                for processor in &track.processors {
                    let Some(caps) = bundle.caps.get(&processor.instance_id) else {
                        return Err(GraphCompileError::PreparedContractMismatch);
                    };
                    let Some(expected) = caps
                        .main_output_bus
                        .and_then(|bus| caps.output_latency_frames.get(&bus))
                        .and_then(|latency| u32::try_from(*latency).ok())
                    else {
                        return Err(GraphCompileError::PreparedContractMismatch);
                    };
                    if processor.latency_samples() != expected {
                        return Err(GraphCompileError::PreparedContractMismatch);
                    }
                }
            }
        }
        for (index, track) in self.tracks.iter().enumerate() {
            let chain_latency = if let Some(bundle) = &self.semantic_bundle {
                *bundle
                    .chain_latencies
                    .get(&track.id)
                    .ok_or(GraphCompileError::PreparedContractMismatch)?
            } else if let Some(chain) = &track.hosted_chain {
                chain.latency_samples()
            } else {
                track.processors.iter().map(|p| p.latency_samples()).sum()
            };
            self.latency_plan.candidates.chain_latencies[index]
                .store(chain_latency, Ordering::Relaxed);
        }
        self.resolve_routing_latency()
    }

    /// Calculates and validates a complete candidate before publishing any active delays.
    fn resolve_routing_latency(&self) -> Result<(), GraphCompileError> {
        let inputs = &self.latency_plan.candidates.input_lags;
        let outputs = &self.latency_plan.candidates.output_lags;
        let chain_latencies = &self.latency_plan.candidates.chain_latencies;
        for lag in inputs.iter().chain(outputs) {
            lag.store(0, Ordering::Relaxed);
        }
        debug_assert_eq!(self.graph_ir.nodes.len(), self.tracks.len());
        let master_input_lag = if let Some(bundle) = &self.semantic_bundle {
            for (index, track) in self.tracks.iter().enumerate() {
                let input = *bundle
                    .input_arrivals
                    .get(&track.id)
                    .ok_or(GraphCompileError::PreparedContractMismatch)?;
                let output = *bundle
                    .output_lags
                    .get(&track.id)
                    .ok_or(GraphCompileError::PreparedContractMismatch)?;
                inputs[index].store(input, Ordering::Relaxed);
                outputs[index].store(output, Ordering::Relaxed);
            }
            bundle.master_input_lag
        } else {
            for &track_index in &self.graph_ir.serial_order {
                let track = &self.tracks[track_index];
                debug_assert_eq!(self.graph_ir.nodes[track_index].track_id, track.id);
                let output_lag = inputs[track_index]
                    .load(Ordering::Relaxed)
                    .saturating_add(chain_latencies[track_index].load(Ordering::Relaxed));
                outputs[track_index].store(output_lag, Ordering::Relaxed);
                for (_, source, destination) in self.graph_ir.ordinary_send_edges() {
                    if source == track_index {
                        inputs[destination].fetch_max(output_lag, Ordering::Relaxed);
                    }
                }
                for route in self
                    .port_routes
                    .iter()
                    .filter(|route| route.enabled && route.source_track == track_index)
                {
                    let destination = &self.tracks[route.destination_track];
                    let source_lag = self.route_source_lag_candidate(route, inputs, outputs);
                    let needed = match route.destination {
                        RouteDestination::TrackInput => source_lag,
                        RouteDestination::Stage { processor, .. } => {
                            source_lag.saturating_sub(chain_prefix_latency(destination, processor))
                        }
                    };
                    inputs[route.destination_track].fetch_max(needed, Ordering::Relaxed);
                }
            }
            outputs
                .iter()
                .enumerate()
                .filter(|(index, _)| self.tracks[*index].kind != TrackKind::Master)
                .map(|(_, lag)| lag.load(Ordering::Relaxed))
                .max()
                .unwrap_or(0)
        };
        if let Some(master) = self.master {
            inputs[master].store(master_input_lag, Ordering::Relaxed);
            if self.semantic_bundle.is_none() {
                outputs[master].store(
                    master_input_lag
                        .saturating_add(chain_latencies[master].load(Ordering::Relaxed)),
                    Ordering::Relaxed,
                );
            } else if let Some(bundle) = &self.semantic_bundle
                && outputs[master].load(Ordering::Relaxed) != bundle.endpoint_lag
            {
                return Err(GraphCompileError::PreparedContractMismatch);
            }
        }
        let capacity = crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES as u32;
        let mut required = 0_u32;
        for (index, track) in self.tracks.iter().enumerate() {
            if track.kind != TrackKind::Master {
                required = required.max(
                    master_input_lag
                        .saturating_sub(outputs[index].load(Ordering::Relaxed))
                        .saturating_add(bypassed_chain_latency(track)),
                );
            }
        }
        for (_, source, destination) in self.graph_ir.ordinary_send_edges() {
            required = required.max(
                inputs[destination]
                    .load(Ordering::Relaxed)
                    .saturating_sub(outputs[source].load(Ordering::Relaxed))
                    .saturating_add(bypassed_chain_latency(&self.tracks[source])),
            );
        }
        for route in self.port_routes.iter().filter(|route| route.enabled) {
            let source = self.route_source_lag_candidate(route, inputs, outputs);
            let destination_track = &self.tracks[route.destination_track];
            let destination = inputs[route.destination_track]
                .load(Ordering::Relaxed)
                .saturating_add(match route.destination {
                    RouteDestination::TrackInput => 0,
                    RouteDestination::Stage { processor, .. } => {
                        chain_prefix_latency(destination_track, processor)
                    }
                });
            required = required.max(destination.saturating_sub(source));
        }
        if required > capacity {
            let error = GraphCompileError::PdcCapacityExceeded {
                required_frames: required,
                capacity_frames: capacity,
            };
            self.latency_plan.last_failure.store(
                (u64::from(required) << 32) | u64::from(capacity),
                Ordering::Release,
            );
            return Err(error);
        }
        let history_capacity = crate::transport_map::maximum_retained_lag(self.block_frames);
        let history_required = outputs
            .iter()
            .map(|lag| lag.load(Ordering::Relaxed))
            .max()
            .unwrap_or(0);
        if history_required > history_capacity {
            let error = GraphCompileError::PdcCapacityExceeded {
                required_frames: history_required,
                capacity_frames: history_capacity,
            };
            self.latency_plan.last_failure.store(
                (u64::from(history_required) << 32) | u64::from(history_capacity),
                Ordering::Release,
            );
            return Err(error);
        }
        // All computed delays fit. Publish the plan and update bounded delay lines.
        for (index, track) in self.tracks.iter().enumerate() {
            track.chain_latency.store(
                chain_latencies[index].load(Ordering::Relaxed),
                Ordering::Release,
            );
            track.input_lag.store(
                if track.kind == TrackKind::Master {
                    master_input_lag
                } else {
                    inputs[index].load(Ordering::Relaxed)
                },
                Ordering::Release,
            );
            track
                .main_output_delay
                .set_delay(if track.kind == TrackKind::Master {
                    0
                } else {
                    master_input_lag
                        .saturating_sub(outputs[index].load(Ordering::Relaxed))
                        .saturating_add(bypassed_chain_latency(track))
                });
            track.compensated_delay.store(
                if matches!(track.kind, TrackKind::Audio | TrackKind::Midi) {
                    inputs[index].load(Ordering::Relaxed)
                } else {
                    0
                },
                Ordering::Release,
            );
            self.latency_plan.output_lags[index]
                .store(outputs[index].load(Ordering::Relaxed), Ordering::Release);
        }
        for (send_index, source, destination) in self.graph_ir.ordinary_send_edges() {
            self.sends[send_index].delay.set_delay(
                inputs[destination]
                    .load(Ordering::Relaxed)
                    .saturating_sub(outputs[source].load(Ordering::Relaxed))
                    .saturating_add(bypassed_chain_latency(&self.tracks[source])),
            );
        }
        for route in &self.port_routes {
            let source = self.route_source_lag_candidate(route, inputs, outputs);
            let destination_track = &self.tracks[route.destination_track];
            let destination = inputs[route.destination_track]
                .load(Ordering::Relaxed)
                .saturating_add(match route.destination {
                    RouteDestination::TrackInput => 0,
                    RouteDestination::Stage { processor, .. } => {
                        chain_prefix_latency(destination_track, processor)
                    }
                });
            route
                .uncompensated
                .store(destination < source, Ordering::Release);
            route.delay.set_delay(destination.saturating_sub(source));
        }
        for track in &self.tracks {
            if let Some(tap) = &track.route_tap {
                tap.pre_delay.set_delay(0);
                tap.post_delay.set_delay(0);
            }
        }
        self.latency_plan.last_failure.store(0, Ordering::Release);
        Ok(())
    }

    fn route_source_lag_candidate(
        &self,
        route: &CompiledPortRoute,
        inputs: &[AtomicU32],
        outputs: &[AtomicU32],
    ) -> u32 {
        let track = &self.tracks[route.source_track];
        let input = inputs[route.source_track].load(Ordering::Relaxed);
        match route.source {
            RouteSource::TrackOutput { .. } => outputs[route.source_track].load(Ordering::Relaxed),
            RouteSource::Stage { processor, .. } => {
                input.saturating_add(chain_prefix_latency(track, processor + 1))
            }
        }
    }

    /// Returns dynamic plugin parameters keyed by instance.
    pub fn plugin_parameters(&self) -> PluginParameterMap {
        let mut map = std::collections::HashMap::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                    map.insert(processor.instance_id, chain.plugin_parameters().to_vec());
                }
            }
        }
        map
    }

    /// Returns a non-RT control handle for an existing sandbox instance.
    pub(crate) fn native_plugin_editor(
        &self,
        instance: InstanceId,
    ) -> Option<crate::NativePluginEditor> {
        self.tracks
            .iter()
            .flat_map(|track| {
                track
                    .processors
                    .iter()
                    .enumerate()
                    .map(move |(index, processor)| (track, index, processor))
            })
            .find_map(|(track, index, processor)| {
                if processor.instance_id != instance {
                    return None;
                }
                match &processor.processor {
                    CompiledProcessorKind::SandboxGain(chain) => Some(crate::NativePluginEditor {
                        chain: Arc::clone(chain),
                        capture_runtime: None,
                        capture_graph: None,
                        timeline_ledger: track.timeline_midi_ledgers[index].clone(),
                        live_notes: Arc::clone(&track.live_notes),
                    }),
                    _ => None,
                }
            })
    }

    pub(crate) fn live_external_instances(&self) -> Vec<InstanceId> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .filter(|processor| !matches!(processor.processor, CompiledProcessorKind::BuiltIn(_)))
            .map(|processor| processor.instance_id)
            .collect()
    }

    /// Only an actual inline CLAP member can take the explicit unknown-loss recovery path.
    pub(crate) fn can_reinstantiate_unknown_clap(&self, instance: InstanceId) -> bool {
        self.tracks.iter().any(|track| {
            track.processors.iter().any(|processor| {
                processor.instance_id == instance
                    && match &processor.processor {
                        CompiledProcessorKind::Hosted { chain_index, .. } => {
                            track.hosted_chain.as_ref().is_some_and(|chain| {
                                chain.can_reinstantiate_unknown_only(*chain_index)
                            })
                        }
                        _ => false,
                    }
            })
        })
    }

    /// Hosted chains are owned by a graph and rebuilt, never adopted from the pool.
    pub(crate) fn has_hosted_clap_instance(&self, instance: InstanceId) -> bool {
        self.tracks.iter().any(|track| {
            track.hosted_chain.is_some()
                && track.processors.iter().any(|processor| {
                    processor.instance_id == instance
                        && matches!(&processor.processor, CompiledProcessorKind::Hosted { .. })
                })
        })
    }

    /// Captures every live external processor's opaque state outside the RT path.
    #[cfg(test)]
    pub(crate) fn capture_external_plugin_states(&self) -> ExternalPluginStateCapture {
        self.capture_external_plugin_states_matching(None)
    }

    #[cfg(test)]
    pub(crate) fn capture_external_plugin_states_matching(
        &self,
        instances: Option<&[InstanceId]>,
    ) -> ExternalPluginStateCapture {
        self.capture_states(instances, None, None, None, &[])
    }

    pub(crate) fn capture_states(
        &self,
        instances: Option<&[InstanceId]>,
        transport: Option<&crate::TransportControl>,
        deadline: Option<std::time::Instant>,
        project: Option<&Project>,
        retiring: &[InstanceId],
    ) -> ExternalPluginStateCapture {
        let mut states = Vec::new();
        let mut failed_instances = Vec::new();
        let mut sandbox_boundaries = Vec::new();
        let mut no_clap_state = Vec::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if instances.is_some_and(|instances| !instances.contains(&processor.instance_id)) {
                    continue;
                }
                if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                    failed_instances.push(processor.instance_id);
                    continue;
                }
                let state = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(_) => continue,
                    CompiledProcessorKind::SandboxGain(chain) => {
                        if !matches!(
                            chain.health(),
                            float_plugin_sandbox::PluginHealth::Available
                                | float_plugin_sandbox::PluginHealth::BypassedUnhealthy
                        ) {
                            failed_instances.push(processor.instance_id);
                            continue;
                        }
                        // Re-arming a broken receipt can invoke a different long-lived
                        // control command. A retiring edit instead asks for confirmation.
                        if deadline.is_some() && chain.has_input_gap() {
                            failed_instances.push(processor.instance_id);
                            continue;
                        }
                        if chain.has_input_gap()
                            && let Some(transport) = transport
                        {
                            let revision = transport.live_input_revision();
                            let editor = self
                                .native_plugin_editor(processor.instance_id)
                                .expect("existing processor");
                            if chain
                                .rearm_input_gap_for_capture(
                                    || editor.clear_external_notes(),
                                    || transport.live_input_revision() == revision,
                                )
                                .is_err()
                            {
                                failed_instances.push(processor.instance_id);
                                continue;
                            }
                        }
                        let token = match deadline {
                            Some(deadline) => chain.editor_capture_token_before(deadline),
                            None => chain.editor_capture_token_after_settlement(),
                        };
                        let Some(token) = token else {
                            failed_instances.push(processor.instance_id);
                            continue;
                        };
                        let state = match deadline {
                            Some(deadline) => chain.save_state_for_edit(deadline),
                            None => chain.save_state(),
                        };
                        match state {
                            Ok(state) if chain.editor_capture_token_is_current(token) => {
                                let id = processor.instance_id;
                                let effect =
                                    project.filter(|_| !retiring.contains(&id)).and_then(|p| {
                                        p.tracks()
                                            .iter()
                                            .flat_map(|t| t.chain())
                                            .find(|e| e.id() == id)
                                    });
                                sandbox_boundaries.push(CapturedSandboxBoundary::capture(
                                    id, chain, token, effect, deadline,
                                ));
                                state
                            }
                            Err(float_plugin_sandbox::SandboxError::NoClapState)
                                if chain.editor_capture_token_is_current(token)
                                    && chain.poll_health()
                                        == float_plugin_sandbox::PluginHealth::Available =>
                            {
                                // Keep the failure unless the caller explicitly allows reconstruction.
                                no_clap_state.push(processor.instance_id);
                                failed_instances.push(processor.instance_id);
                                continue;
                            }
                            Ok(_) | Err(_) => {
                                failed_instances.push(processor.instance_id);
                                continue;
                            }
                        }
                    }
                    CompiledProcessorKind::Hosted { chain_index, .. } => {
                        let Some(chain) = track.hosted_chain.as_ref() else {
                            failed_instances.push(processor.instance_id);
                            continue;
                        };
                        match chain.save_state(*chain_index) {
                            Ok(state) => state,
                            Err(_) => {
                                failed_instances.push(processor.instance_id);
                                continue;
                            }
                        }
                    }
                };
                if deadline.is_some_and(|deadline| std::time::Instant::now() >= deadline) {
                    failed_instances.push(processor.instance_id);
                } else {
                    states.push((processor.instance_id, state));
                }
            }
        }
        ExternalPluginStateCapture {
            states,
            failed_instances,
            sandbox_boundaries,
            no_clap_state,
        }
    }

    /// Retains only sandbox handles; in-process CLAP never crosses to a capture worker.
    pub(crate) fn sandbox_capture_targets(
        &self,
        project: &Project,
    ) -> Vec<crate::plugin_capture::SandboxCaptureTarget> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .filter_map(|processor| {
                let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
                    return None;
                };
                let effect = project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .find(|effect| effect.id() == processor.instance_id)?;
                Some(crate::plugin_capture::SandboxCaptureTarget {
                    effect: effect.clone(),
                    editor_token: chain.editor_capture_token(),
                    chain: Arc::clone(chain),
                })
            })
            .collect()
    }

    pub(crate) fn matches_sandbox_capture_target(
        &self,
        target: &crate::plugin_capture::SandboxCaptureTarget,
    ) -> bool {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| {
                processor.instance_id == target.effect.id()
                    && matches!(&processor.processor,
                CompiledProcessorKind::SandboxGain(chain) if Arc::ptr_eq(chain, &target.chain))
            })
    }

    /// Captures retained CLAP on its owning Service thread, preserving affinity.
    pub(crate) fn capture_hosted_plugin_states(
        &self,
        instances: Option<&[InstanceId]>,
    ) -> ExternalPluginStateCapture {
        let mut captured = ExternalPluginStateCapture {
            states: Vec::new(),
            failed_instances: Vec::new(),
            sandbox_boundaries: Vec::new(),
            no_clap_state: Vec::new(),
        };
        for track in &self.tracks {
            for processor in &track.processors {
                let CompiledProcessorKind::Hosted { chain_index, .. } = &processor.processor else {
                    continue;
                };
                if instances.is_some_and(|instances| !instances.contains(&processor.instance_id)) {
                    continue;
                }
                let state = track
                    .hosted_chain
                    .as_ref()
                    .and_then(|chain| chain.save_state(*chain_index).ok());
                if let Some(state) = state {
                    captured.states.push((processor.instance_id, state));
                } else {
                    captured.failed_instances.push(processor.instance_id);
                }
            }
        }
        captured
    }

    pub(crate) fn drop_audit(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.drop_audit)
    }

    pub(crate) fn start_processing(&self) {
        for track in &self.tracks {
            if let Some(chain) = &track.hosted_chain {
                let _ = chain.start_processing();
            }
        }
        #[cfg(all(test, feature = "test-clap-lifecycle"))]
        a1_error_contract_tests::apply_start_fault(self);
    }

    pub(crate) fn start_processing_reusing(&self, previous: Option<&Self>) {
        for track in &self.tracks {
            if let Some(chain) = &track.hosted_chain
                && !previous.is_some_and(|graph| {
                    graph.tracks.iter().any(|other| {
                        other
                            .hosted_chain
                            .as_ref()
                            .is_some_and(|other_chain| Arc::ptr_eq(chain, other_chain))
                    })
                })
            {
                let _ = chain.start_processing();
            }
        }
        #[cfg(all(test, feature = "test-clap-lifecycle"))]
        a1_error_contract_tests::apply_start_fault(self);
    }

    pub(crate) fn stop_processing_reusing(&self, next: &Self) {
        for track in &self.tracks {
            if let Some(chain) = &track.hosted_chain
                && !next.tracks.iter().any(|other| {
                    other
                        .hosted_chain
                        .as_ref()
                        .is_some_and(|other_chain| Arc::ptr_eq(chain, other_chain))
                })
            {
                chain.stop_processing();
            }
        }
    }

    // Test callers run between blocks on the owning thread. Resolve the exact
    // compiled Hosted index; never stop a whole graph to emulate member failure.
    #[cfg(all(test, feature = "test-clap-lifecycle"))]
    pub(crate) fn test_set_hosted_member_started(
        &self,
        instance: InstanceId,
        started: bool,
    ) -> bool {
        for track in &self.tracks {
            for processor in &track.processors {
                if processor.instance_id == instance
                    && let CompiledProcessorKind::Hosted { chain_index, .. } = &processor.processor
                {
                    return track
                        .hosted_chain
                        .as_ref()
                        .is_some_and(|chain| chain.test_set_member_started(*chain_index, started));
                }
            }
        }
        false
    }

    pub(crate) fn stop_processing(&self) {
        for track in &self.tracks {
            if let Some(chain) = &track.hosted_chain {
                chain.stop_processing();
            }
        }
    }

    /// Clears stateful processor history before a deterministic offline pass.
    ///
    /// Offline graphs are retained to avoid repeatedly launching native plug-in
    /// children. Reset is sent on the control side, never from the RT callback.
    pub(crate) fn reset_for_offline_render(
        &self,
        master_sum_target: Option<usize>,
    ) -> Result<(), GraphCompileError> {
        for processor in self.offline_render_processors(master_sum_target) {
            processor.reset_for_offline_render()?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn render_block(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        events: &mut crate::event::RtEventReceiver,
        transport: TransportRenderContext,
    ) {
        self.external_rt_event_receiver_used
            .store(true, Ordering::Release);
        let _ = self.render_block_impl(timeline_start, output, Some(events), transport, None);
        self.master_meter.capture(output);
    }

    // One transport segment of a Runtime-owned physical callback. The caller
    // owns the single receiver finish boundary, including all silent exits.
    pub(crate) fn render_callback_segment(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        events: &mut crate::event::RtEventReceiver,
        transport: TransportRenderContext,
        event_base: usize,
        callback_frames: usize,
    ) {
        self.external_rt_event_receiver_used
            .store(true, Ordering::Release);
        let _ = self.render_block_impl_context(
            timeline_start,
            output,
            Some(events),
            transport,
            None,
            Some(CallbackQuantum {
                offset: event_base,
                frames: callback_frames,
            }),
        );
        self.master_meter.capture(output);
    }

    pub(crate) fn set_note_chase_enabled(&self, enabled: bool) {
        self.note_chase_enabled.store(enabled, Ordering::Relaxed);
    }

    /// Silences the timeline's own contribution without stopping the graph.
    pub(crate) fn set_timeline_idle(&self, idle: bool) {
        let was_idle = self.timeline_idle.swap(idle, Ordering::Relaxed);
        if idle && !was_idle {
            self.request_timeline_stop_release();
        }
    }

    pub(crate) fn request_timeline_stop_release(&self) {
        self.timeline_release_pending.store(true, Ordering::Release);
        for track in &self.tracks {
            track.resume_after_stop.store(true, Ordering::Release);
            track.last_midi_sample.store(i64::MIN, Ordering::Release);
        }
    }

    pub(crate) fn declick_ramp_samples(&self) -> u32 {
        mix_ramp_samples(self.sample_rate)
    }

    pub(crate) fn effect_declick_ramp_samples(&self) -> u32 {
        self.sample_rate.saturating_mul(EFFECT_RAMP_MILLISECONDS) / 1_000
    }

    /// Renders through the same compiled graph code without an RT event source.
    pub fn render_offline_block(&self, timeline_start: u64, output: &mut [f32]) {
        self.render_block_impl(
            timeline_start,
            output,
            None,
            TransportRenderContext {
                playing: true,
                recording: false,
                loop_enabled: self.loop_region.enabled(),
                loop_start: self.loop_region.start(),
                loop_end: self.loop_region.end(),
                timeline_epoch: 0,
                transport_epoch: 0,
            },
            None,
        );
        self.master_meter.capture(output);
    }

    /// Renders one offline block and fails if a sandboxed processor cannot produce it.
    ///
    /// This legacy checked API reports plug-in failures only. Strict callers must
    /// compare the audit fallback counter before and after rendering.
    pub fn render_offline_block_checked(
        &self,
        timeline_start: u64,
        output: &mut [f32],
    ) -> Result<(), GraphRenderFailure> {
        self.render_offline_block_checked_with_target(timeline_start, output, None)
    }

    /// Attempts to acquire the graph's shared state lease.
    pub(crate) fn try_state_lease(&self) -> Option<crate::state_lease::StateLeaseGuard> {
        self.state_lease.try_acquire()
    }

    /// Only a retained stream can reopen without discarding the final output.
    pub(crate) fn keeps_shared_streams(&self, candidate: &Self) -> bool {
        self.tracks.iter().flat_map(|t| &t.processors).all(|p| {
            let CompiledProcessorKind::SandboxGain(chain) = &p.processor else {
                return true;
            };
            !candidate.shares_sandbox_chain(p.instance_id, chain)
                || self.retains_sandbox_stream(candidate, chain)
        })
    }

    pub(crate) fn shared_reset_pending(&self, candidate: &Self) -> bool {
        self.tracks.iter().flat_map(|t| &t.processors).any(|p| {
            matches!(&p.processor, CompiledProcessorKind::SandboxGain(chain)
                if chain.control_thread_reset_pending()
                    && candidate.shares_sandbox_chain(p.instance_id, chain))
        })
    }

    /// Freezes retained sandbox publishers that the candidate graph actually shares.
    pub(crate) fn begin_sandbox_activation_quiesce(&self, candidate: &Self) {
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && candidate.shares_sandbox_chain(processor.instance_id, chain)
                {
                    chain.begin_activation_quiesce();
                }
            }
        }
    }

    /// Polls each retained sandbox's live owner words and final published request.
    /// Once all are ready, releases the outputs that replacement streams must skip.
    pub(crate) fn sandbox_activation_quiescent(&self, candidate: &Self) -> bool {
        let mut ready = true;
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && candidate.shares_sandbox_chain(processor.instance_id, chain)
                {
                    // A terminal sandbox worker cannot acknowledge its final request.
                    // Keep its bypassed handle and health for explicit retry, but
                    // never block unrelated edits on an abandoned receipt.
                    if chain.health() == PluginHealth::Crashed {
                        continue;
                    }
                    ready &= self.poll_sandbox_activation(candidate, chain)
                        == float_plugin_sandbox::SandboxActivationQuiesceStatus::Ready;
                }
            }
        }
        if !ready {
            return false;
        }
        // Only now is no child left that can refuse. Discarding earlier would cost
        // the old graph a block and make an immediate retry ask for recovery.
        for processor in self.tracks.iter().flat_map(|track| &track.processors) {
            if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                && candidate.shares_sandbox_chain(processor.instance_id, chain)
                && !self.retains_sandbox_stream(candidate, chain)
            {
                chain.discard_quiesced_output();
            }
        }
        true
    }

    /// Polls one shared child without using up its final output.
    fn poll_sandbox_activation(
        &self,
        candidate: &Self,
        chain: &Arc<SandboxGainChain>,
    ) -> float_plugin_sandbox::SandboxActivationQuiesceStatus {
        if self.retains_sandbox_stream(candidate, chain) {
            chain.poll_activation_quiesce_preserving_output()
        } else {
            chain.poll_activation_quiesce_deferring_discard()
        }
    }

    pub(crate) fn sandbox_activation_recreate_required(&self, candidate: &Self) -> bool {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && candidate.shares_sandbox_chain(processor.instance_id, chain)
                {
                    // As in `sandbox_activation_quiescent`: a dead worker owes nothing.
                    if chain.health() == PluginHealth::Crashed {
                        return false;
                    }
                    return self.poll_sandbox_activation(candidate, chain)
                        == float_plugin_sandbox::SandboxActivationQuiesceStatus::RecreateRequired;
                }
                false
            })
    }

    pub(crate) fn sandbox_activation_quiescent_for_test(
        &self,
        instance: InstanceId,
    ) -> Option<bool> {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .find_map(|processor| {
                (processor.instance_id == instance).then_some(())?;
                match &processor.processor {
                    CompiledProcessorKind::SandboxGain(chain) => {
                        Some(chain.poll_activation_quiesce())
                    }
                    _ => None,
                }
            })
    }

    #[cfg(test)]
    pub(crate) fn retains_foreign_bypass_state_for_test(&self, candidate: &Self) -> bool {
        self.shares_state_lease_with(candidate)
            && self.tracks.iter().flat_map(|track| &track.processors).all(|source| {
                let CompiledProcessorKind::SandboxGain(chain) = &source.processor else {
                    return true;
                };
                self.retains_sandbox_stream(candidate, chain)
                    && candidate.tracks.iter().flat_map(|track| &track.processors).any(|target| {
                        target.instance_id == source.instance_id
                            && matches!((&source.bypass_delay, &target.bypass_delay), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
                    })
            })
    }

    fn retains_sandbox_stream(&self, candidate: &Self, chain: &Arc<SandboxGainChain>) -> bool {
        self.tracks.iter().filter_map(|track| track.staged.as_ref()).flat_map(|staged| &staged.segments).any(|segment| {
            let StageSegment::Foreign(source) = segment else { return false; };
            Arc::ptr_eq(&source.chain, chain) && candidate.tracks.iter().filter_map(|track| track.staged.as_ref()).flat_map(|staged| &staged.segments).any(|target| matches!(target, StageSegment::Foreign(target) if Arc::ptr_eq(source,target)))
        })
    }

    fn shares_sandbox_chain(&self, instance: InstanceId, expected: &Arc<SandboxGainChain>) -> bool {
        self.tracks.iter().flat_map(|track| &track.processors).any(|processor| {
            processor.instance_id == instance
                && matches!(&processor.processor, CompiledProcessorKind::SandboxGain(chain) if Arc::ptr_eq(chain, expected))
        })
    }

    pub(crate) fn has_shared_sandbox_instances(&self, candidate: &Self) -> bool {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| {
                matches!(&processor.processor, CompiledProcessorKind::SandboxGain(chain)
                if candidate.shares_sandbox_chain(processor.instance_id, chain))
            })
    }

    pub(crate) fn shares_state_lease_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.state_lease, &other.state_lease)
    }

    /// Whether this graph's processors keep the program they were compiled from.
    ///
    /// A semantic graph drops every RT plug-in parameter and lane write event, and
    /// its strict Service never writes processor parameters in place. The committed
    /// project of the moment it is displaced therefore still describes its processors
    /// while the callback keeps rendering it. Runtime in-place writes are tracked
    /// separately and invalidate that description.
    pub(crate) fn describes_processors_by_program(&self) -> bool {
        let Some(bundle) = &self.semantic_bundle else {
            return false;
        };
        self.tracks.iter().all(|track| {
            track.hosted_chain.is_none()
                || (bundle.profile == CompileProfile::SemanticSelfClap
                    && track
                        .processors
                        .iter()
                        .enumerate()
                        .all(|(index, processor)| {
                            matches!(&processor.processor, CompiledProcessorKind::Hosted {
                            chain_index, kind: HostedProcessorKind::Eq
                        } if *chain_index == index)
                        }))
        })
    }

    /// Whether `candidate` may receive this graph's fixed-PDC history at adoption.
    ///
    /// Semantic Bus fader and pan profiles, and matching self-CLAP profiles,
    /// use delays fixed by the prepared contract.
    pub(crate) fn pdc_history_copy_applicable(&self, candidate: &Self) -> bool {
        let bus_fader = |graph: &Self| {
            graph.semantic_bundle.as_ref().is_some_and(|bundle| {
                matches!(
                    bundle.profile,
                    CompileProfile::SemanticBusFader
                        | CompileProfile::SemanticBusPan
                        | CompileProfile::SemanticMusicMaking
                )
            })
        };
        let self_clap = |graph: &Self| {
            graph
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticSelfClap)
        };
        ((bus_fader(self) && bus_fader(candidate)) || (self_clap(self) && self_clap(candidate)))
            && self.sample_rate == candidate.sample_rate
            && self.tempo_map == candidate.tempo_map
            && self.last_pdc_failure().is_none()
            && candidate.last_pdc_failure().is_none()
    }

    /// Copies fixed-PDC history from this graph, the one the callback actually
    /// rendered, into the published `candidate` it is about to adopt.
    ///
    /// The RT caller must have checked that core workers are quiescent and that the
    /// transport continued without a seek, stop, or loop since this graph last
    /// rendered. Both state leases are taken without waiting; if either is held,
    /// nothing is written. Every pair is validated before any history is copied.
    ///
    /// A Bus output delay holds samples already scaled by its previous fader.
    /// Its history is retained when its incoming program and processing are
    /// compatible, even if its own fader automation changed. Downstream paths
    /// retain their already-rendered input under the same causal rule.
    pub(crate) fn copy_pdc_history_into(&self, candidate: &Self) -> PdcHistoryCopy {
        if !self.pdc_history_copy_applicable(candidate) {
            return PdcHistoryCopy::NotApplicable;
        }
        let Some(_source_lease) = self.try_state_lease() else {
            return PdcHistoryCopy::Busy;
        };
        // One lease may cover both graphs; it must not be acquired twice.
        let _candidate_lease = if self.shares_state_lease_with(candidate) {
            None
        } else {
            let Some(lease) = candidate.try_state_lease() else {
                return PdcHistoryCopy::Busy;
            };
            Some(lease)
        };
        let allow_hosted = self
            .semantic_bundle
            .as_ref()
            .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticSelfClap);
        if self
            .semantic_bundle
            .as_ref()
            .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticMusicMaking)
            && candidate
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticMusicMaking)
        {
            for target in &candidate.tracks {
                if let Some(source) = self.tracks.iter().find(|source| source.id == target.id)
                    && retained_midi_clock_compatible(source, target)
                {
                    // Copy at callback adoption, under both leases, from the graph
                    // actually rendered. A compile-time cursor snapshot would be stale.
                    target.last_midi_sample.store(
                        source.last_midi_sample.load(Ordering::Acquire),
                        Ordering::Release,
                    );
                    // The shared ledger carries an unconsumed chase through a
                    // second adoption. Only a bypass transition changes it.
                    for &index in &target.external_midi_processors {
                        let previous = &source.processors[index];
                        let next = &target.processors[index];
                        if previous.is_bypassed() != next.is_bypassed()
                            && (previous.control_only_bypass() || next.control_only_bypass())
                            && let Some(ledger) = &next.timeline_midi_ledger
                        {
                            ledger
                                .chase_on_resume
                                .store(!next.is_bypassed(), Ordering::Release);
                        }
                    }
                }
            }
        }
        let send_base = candidate.tracks.len();
        // A separate source-program plan avoids tying send eligibility to the
        // source's main-output ring. The bounded fixed point handles nested buses
        // without recursion or allocation on the callback.
        let source_base = send_base + candidate.sends.len();
        for slot in &candidate.pdc_history_plan[source_base..] {
            slot.store(0, Ordering::Relaxed);
        }
        for _ in 0..candidate.tracks.len() {
            for (index, target) in candidate.tracks.iter().enumerate() {
                let Some(source_index) = self.tracks.iter().position(|track| track.id == target.id)
                else {
                    continue;
                };
                let source = &self.tracks[source_index];
                let incoming = target.kind != TrackKind::Bus
                    || self.pdc_bus_incoming_compatible(
                        candidate,
                        source_index,
                        index,
                        source_base,
                    );
                if incoming
                    && pdc_history_track_program_compatible(
                        source,
                        target,
                        target.kind == TrackKind::Bus,
                        allow_hosted,
                        false,
                    )
                {
                    candidate.pdc_history_plan[source_base + index]
                        .store(source_index + 1, Ordering::Relaxed);
                }
            }
        }
        for (index, target) in candidate.tracks.iter().enumerate() {
            let source = self
                .tracks
                .iter()
                .position(|track| track.id == target.id)
                .filter(|&source_index| {
                    let source = &self.tracks[source_index];
                    let program = if target.kind == TrackKind::Bus {
                        self.pdc_bus_incoming_compatible(
                            candidate,
                            source_index,
                            index,
                            source_base,
                        ) && pdc_history_track_program_compatible(
                            source,
                            target,
                            true,
                            allow_hosted,
                            false,
                        )
                    } else {
                        candidate.pdc_history_plan[source_base + index].load(Ordering::Relaxed)
                            == source_index + 1
                            || (allow_hosted
                                && target.kind == TrackKind::Audio
                                && pdc_history_track_program_compatible(
                                    source,
                                    target,
                                    false,
                                    allow_hosted,
                                    true,
                                ))
                    };
                    program
                        && (target.kind != TrackKind::Bus || target.main_output_delay.delay() != 0)
                        && target
                            .main_output_delay
                            .history_compatible_with(&source.main_output_delay)
                });
            candidate.pdc_history_plan[index]
                .store(source.map_or(0, |source| source + 1), Ordering::Relaxed);
        }
        for (index, target) in candidate.sends.iter().enumerate() {
            // Pair each ordinary route with the first unused compatible donor.
            // The delay stores pre-gain samples, so gain is not part of this
            // equivalence class. Earlier assignments make duplicate routes a
            // one-to-one, ordered mapping rather than reusing one ring.
            let source = self
                .sends
                .iter()
                .enumerate()
                .find(|(source_index, source)| {
                    source.enabled
                        && target.enabled
                        && source.pre_fader == target.pre_fader
                        && self.tracks[source.destination].id
                            == candidate.tracks[target.destination].id
                        && candidate.pdc_history_plan[source_base + target.source]
                            .load(Ordering::Relaxed)
                            == source.source + 1
                        && target.delay.history_compatible_with(&source.delay)
                        && !candidate.pdc_history_plan[send_base..send_base + index]
                            .iter()
                            .any(|slot| slot.load(Ordering::Relaxed) == source_index + 1)
                });
            candidate.pdc_history_plan[send_base + index].store(
                source.map_or(0, |(source_index, _)| source_index + 1),
                Ordering::Relaxed,
            );
        }
        let mut delays = 0;
        for (index, target) in candidate.tracks.iter().enumerate() {
            let slot = &candidate.pdc_history_plan[index];
            let Some(source) = slot.load(Ordering::Relaxed).checked_sub(1) else {
                continue;
            };
            if target
                .main_output_delay
                .copy_compatible_history_from(&self.tracks[source].main_output_delay)
            {
                delays += 1;
            } else {
                slot.store(0, Ordering::Relaxed);
            }
        }
        for (index, target) in candidate.sends.iter().enumerate() {
            let slot = &candidate.pdc_history_plan[send_base + index];
            let Some(source) = slot.load(Ordering::Relaxed).checked_sub(1) else {
                continue;
            };
            if target
                .delay
                .copy_compatible_history_from(&self.sends[source].delay)
            {
                delays += 1;
            } else {
                slot.store(0, Ordering::Relaxed);
            }
        }
        PdcHistoryCopy::Copied { delays }
    }

    fn pdc_bus_incoming_compatible(
        &self,
        candidate: &Self,
        source_bus: usize,
        target_bus: usize,
        source_base: usize,
    ) -> bool {
        if self
            .port_routes
            .iter()
            .any(|route| route.destination_track == source_bus)
            || candidate
                .port_routes
                .iter()
                .any(|route| route.destination_track == target_bus)
        {
            return false;
        }
        let mut old = self
            .sends
            .iter()
            .filter(|send| send.enabled && send.destination == source_bus);
        let mut new = candidate
            .sends
            .iter()
            .filter(|send| send.enabled && send.destination == target_bus);
        loop {
            match (old.next(), new.next()) {
                (None, None) => return true,
                (Some(source), Some(target)) => {
                    if source.pre_fader != target.pre_fader
                        || source.gain.to_bits() != target.gain.to_bits()
                        || candidate.pdc_history_plan[source_base + target.source]
                            .load(Ordering::Relaxed)
                            != source.source + 1
                        || !target.delay.history_compatible_with(&source.delay)
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
    }

    /// Whether adoption copied PDC history into this track's direct output delay.
    #[cfg(test)]
    pub(crate) fn pdc_history_copied_for_test(&self, track: TrackId) -> bool {
        self.tracks
            .iter()
            .position(|candidate| candidate.id == track)
            .is_some_and(|index| self.pdc_history_plan[index].load(Ordering::Relaxed) != 0)
    }

    /// Whether adoption copied PDC history into one send delay.
    #[cfg(test)]
    pub(crate) fn pdc_send_history_copied_for_test(&self, send: usize) -> bool {
        self.pdc_history_plan[self.tracks.len() + send].load(Ordering::Relaxed) != 0
    }

    /// Samples the next reads of one track's direct output delay will return.
    #[cfg(test)]
    pub(crate) fn main_output_history_for_test(&self, track: TrackId) -> Vec<(u32, u32)> {
        self.tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .expect("track exists")
            .main_output_delay
            .pending_history_bits_for_test()
    }

    #[cfg(test)]
    pub(crate) fn main_output_delay_frames_for_test(&self, track: TrackId) -> Option<u32> {
        self.tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .map(|track| track.main_output_delay.delay())
    }

    /// Whether one track's direct output delay has never been written.
    #[cfg(test)]
    pub(crate) fn main_output_delay_pristine_for_test(&self, track: TrackId) -> bool {
        self.tracks
            .iter()
            .find(|candidate| candidate.id == track)
            .expect("track exists")
            .main_output_delay
            .is_pristine_for_test()
    }

    /// Reopens only shared sandbox instances after successful candidate adoption.
    pub(crate) fn resume_sandbox_activation_quiesce(&self, previous: &Self) {
        self.resume_except_pending_clap(previous, None);
    }

    pub(crate) fn resume_except_pending_clap(&self, previous: &Self, pending: Option<&Self>) {
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor
                    && previous.shares_sandbox_chain(processor.instance_id, chain)
                    && !(chain.is_clap_child()
                        && pending
                            .is_some_and(|g| g.shares_sandbox_chain(processor.instance_id, chain)))
                {
                    chain.resume_activation_quiesce();
                }
            }
        }
    }

    /// Drops audio that retained stages still hold from before a seek or stop.
    pub(crate) fn forget_staged_audio(&self) {
        for staged in self.tracks.iter().filter_map(|track| track.staged.as_ref()) {
            for segment in &staged.segments {
                let StageSegment::Foreign(stage) = segment else {
                    continue;
                };
                for fifo in stage.fifos.iter().flatten() {
                    fifo.clear_samples();
                }
                for sample in stage.previous_left.iter().chain(&stage.previous_right) {
                    sample.store(0, Ordering::Relaxed);
                }
            }
        }
    }

    /// Drops everything rendered before a seek that has not been output yet: audio
    /// staged for a sandbox, audio waiting in any delay-compensation line, and the
    /// lookahead of latent built-in effects. Echo and reverb state is kept.
    ///
    /// Returns `false` without changing anything while a worker or another
    /// renderer still owns the shared state.
    pub(crate) fn try_forget_audio_before_seek(&self) -> bool {
        let Some(_lease) = self.try_state_lease() else {
            return false;
        };
        self.forget_staged_audio();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::BuiltIn(builtin) = &processor.processor
                    && builtin.latency_samples() > 0
                {
                    builtin.reset_state();
                }
            }
            track.main_output_delay.clear_pending();
            if let Some(tap) = &track.route_tap {
                tap.pre_delay.clear_pending();
                tap.post_delay.clear_pending();
            }
            for delay in track
                .processors
                .iter()
                .filter_map(|p| p.bypass_delay.as_ref())
            {
                delay.clear_pending();
            }
        }
        for send in &self.sends {
            send.delay.clear_pending();
        }
        for route in &self.port_routes {
            route.delay.clear_pending();
        }
        true
    }

    /// Returns whether the shared graph state is quiescent.
    pub(crate) fn state_is_quiescent(&self) -> bool {
        self.state_lease.is_quiescent()
    }

    /// Renders offline with an optional selected track as the master input.
    ///
    /// This non-RT override supports bus stems while preserving normal upstream routing.
    pub(crate) fn render_offline_block_checked_with_target(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        master_sum_target: Option<usize>,
    ) -> Result<(), GraphRenderFailure> {
        let failure = self.render_block_impl(
            timeline_start,
            output,
            None,
            TransportRenderContext {
                playing: true,
                recording: false,
                loop_enabled: self.loop_region.enabled(),
                loop_start: self.loop_region.start(),
                loop_end: self.loop_region.end(),
                timeline_epoch: 0,
                transport_epoch: 0,
            },
            master_sum_target,
        );
        if failure.is_some() {
            output.fill(0.0);
        }
        self.master_meter.capture(output);
        failure.map_or(Ok(()), Err)
    }

    /// Bounds musical input on the private offline graph, without resetting DSP
    /// or moving clip fades. Delayed routing and instrument releases still run.
    pub(crate) fn set_offline_source_end(&mut self, end: i64) {
        for track in &mut self.tracks {
            for clip in &mut track.clips {
                clip.render_end = end;
            }
            track.midi_notes.retain(|note| note.start_sample < end);
            for note in &mut track.midi_notes {
                note.end_sample = note.end_sample.min(end);
            }
            track.midi_note_off_indices = (0..track.midi_notes.len()).collect();
            track
                .midi_note_off_indices
                .sort_by_key(|&index| (track.midi_notes[index].end_sample, index));
            track.midi_events.retain(|event| event.sample < end);
            // Release sustain as well as keys at the boundary. Otherwise a pedal
            // held by the arrangement could sustain the instrument indefinitely.
            if let Some(clip_id) = track
                .midi_notes
                .first()
                .map(|note| note.clip_id)
                .or_else(|| track.midi_events.first().map(|event| event.clip_id))
            {
                for channel in 0..16 {
                    track.midi_events.push(CompiledMidiEvent {
                        clip_id,
                        sample: end,
                        kind: MidiEventKind::ControlChange {
                            controller: 64,
                            value: 0,
                        },
                        channel,
                        muted: AtomicBool::new(false),
                    });
                }
            }
        }
    }

    /// Resolves a compiled track output slot on the non-RT side.
    pub(crate) fn output_index_for_track(&self, track_id: TrackId) -> Option<usize> {
        self.tracks.iter().position(|track| track.id == track_id)
    }

    pub(crate) fn parallel_track_count(&self) -> usize {
        self.tracks.len() - usize::from(self.master.is_some())
    }

    /// Atomically drains post-fader peak amplitudes accumulated since the last query.
    pub fn take_track_meters(&self) -> Vec<(TrackId, f32, f32)> {
        self.tracks
            .iter()
            .map(|track| {
                (
                    track.id,
                    f32::from_bits(track.peak_left_bits.swap(0, Ordering::AcqRel)),
                    f32::from_bits(track.peak_right_bits.swap(0, Ordering::AcqRel)),
                )
            })
            .collect()
    }

    /// Returns current master LUFS and true-peak values from Service-side analysis.
    pub fn master_meter(&self) -> MasterMeterSnapshot {
        self.master_meter.snapshot()
    }

    /// Returns a Hann-windowed fixed-bin spectrum of the most recent master samples.
    pub fn master_spectrum(&self) -> MasterSpectrumSnapshot {
        self.master_meter.spectrum()
    }

    /// Drains peak gain reduction accumulated by built-in dynamics instances.
    pub fn take_gain_reduction_meters(&self) -> Vec<GainReductionSnapshot> {
        let mut meters = Vec::new();
        for track in &self.tracks {
            for processor in &track.processors {
                let Some(gain) =
                    processor.take_gain_reduction(crate::metering::GainReductionReader::Mixer)
                else {
                    continue;
                };
                meters.push(GainReductionSnapshot {
                    instance_id: processor.instance_id,
                    gain_reduction_db: crate::metering::gain_to_reduction_db(gain),
                });
            }
        }
        meters
    }

    /// Reads one built-in instance's editor meters without disturbing mixer readers.
    ///
    /// Returns `None` when the instance is absent from this graph or is not a
    /// built-in processor with a meter tap.
    pub fn instance_meters(&self, instance: InstanceId) -> Option<InstanceMeterSnapshot> {
        let processor = self
            .tracks
            .iter()
            .flat_map(|track| track.processors.iter())
            .find(|processor| processor.instance_id == instance)?;
        let meter = processor.meter.as_ref()?;
        let gain_reduction_db = processor
            .take_gain_reduction(crate::metering::GainReductionReader::Editor)
            .map(crate::metering::gain_to_reduction_db);
        let mut snapshot = meter.snapshot(instance, gain_reduction_db);
        if let CompiledProcessorKind::BuiltIn(processor) = &processor.processor
            && let RtPluginProcessor::DrumSynth(drums) = processor.as_ref()
        {
            snapshot.drum_peaks = Some(crate::metering::DrumPeakLevels::from_linear(
                drums.take_peaks(),
            ));
        }
        Some(snapshot)
    }

    /// Checks the compiled target before control-side audition is queued.
    pub(crate) fn can_trigger_instrument_note(&self, instance: InstanceId) -> bool {
        self.tracks
            .iter()
            .flat_map(|track| &track.processors)
            .any(|processor| {
                processor.instance_id == instance
                    && !processor.bypassed.load(Ordering::Acquire)
                    && match &processor.processor {
                        CompiledProcessorKind::BuiltIn(instrument) => instrument.is_instrument(),
                        CompiledProcessorKind::SandboxGain(chain) => chain.is_instrument(),
                        CompiledProcessorKind::Hosted { .. } => false,
                    }
            })
    }

    pub(crate) fn request_instance_live_midi_reset(&self, instance: InstanceId) -> bool {
        self.tracks
            .iter()
            .find(|track| {
                track
                    .processors
                    .iter()
                    .any(|processor| processor.instance_id == instance)
            })
            .is_some_and(|track| {
                track.request_live_reset();
                true
            })
    }

    /// Plays one note on an instrument for audition, off the timeline.
    ///
    /// A velocity of zero releases the note, following the MIDI convention, so
    /// one entry point serves both a drum pad's one-shot and a held key.
    /// Called only by RT event dispatch; control-side requests never acquire voice
    /// ownership while the callback is rendering. Queue rejection reports failure.
    fn dispatch_instrument_note(&self, instance: InstanceId, note: u8, velocity: u8) -> bool {
        for track in &self.tracks {
            let Some(processor) = track
                .processors
                .iter()
                .find(|candidate| candidate.instance_id == instance)
            else {
                continue;
            };
            if track.live_midi_reset.load(Ordering::Acquire) != 0
                || processor.bypassed.load(Ordering::Acquire)
            {
                return false;
            }
            return match &processor.processor {
                CompiledProcessorKind::BuiltIn(instrument) if instrument.is_instrument() => {
                    if velocity == 0 {
                        instrument.note_off_scoped(note, 0, true);
                    } else {
                        instrument.note_on_scoped(note, velocity, 0, true);
                    }
                    true
                }
                CompiledProcessorKind::SandboxGain(chain) if chain.is_instrument() => chain
                    .push_note_event(float_plugin_sandbox::SandboxNoteEvent {
                        channel: 0,
                        sample_offset: 0,
                        key: note,
                        velocity,
                        note_on: velocity != 0,
                    }),
                CompiledProcessorKind::Hosted { .. } => false,
                _ => false,
            };
        }
        false
    }

    /// Requests a fail-closed MIDI reset without depending on the bounded event queue.
    /// The callback drains stale live events and releases voices using its existing buffers.
    pub fn request_live_midi_reset(&self, track_id: TrackId) -> bool {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return false;
        };
        track.request_live_reset();
        true
    }

    /// Writes an uncommitted built-in parameter value for audition during an editor gesture.
    ///
    /// Refuses (returns false) when the instance is not a built-in processor in this
    /// graph, the value is rejected by the processor, the parameter changes latency
    /// (which would need PDC re-resolution per gesture step), or an automation lane
    /// drives the parameter. A previewed processor is never adopted by the next
    /// compile, so an abandoned preview cannot outlive a graph rebuild.
    pub fn preview_effect_parameter(
        &self,
        instance: InstanceId,
        parameter: &str,
        value: f64,
    ) -> bool {
        for track in &self.tracks {
            let Some(index) = track
                .processors
                .iter()
                .position(|candidate| candidate.instance_id == instance)
            else {
                continue;
            };
            let processor = &track.processors[index];
            if !matches!(processor.processor, CompiledProcessorKind::BuiltIn(_))
                || processor.parameter_affects_latency(parameter)
                || track
                    .automation
                    .iter()
                    .any(|lane| lane.processor == index && lane.parameter == parameter)
            {
                return false;
            }
            processor.previewed.store(true, Ordering::Release);
            if !processor.set_parameter_rt(None, parameter, value, 0) {
                return false;
            }
            if processor.parameter_requires_output_transition(parameter) {
                self.parameter_revision.fetch_add(1, Ordering::AcqRel);
            }
            return true;
        }
        false
    }

    pub(crate) fn capture_master_output(&self, output: &[f32]) {
        self.master_meter.capture(output);
    }

    pub(crate) fn is_music_parallel_profile(&self) -> bool {
        self.semantic_bundle
            .as_ref()
            .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticMusicMaking)
    }

    // Only called after all source workers completed, while the pool retains the state lease.
    pub(crate) fn finish_parallel_master(
        &self,
        timeline_start: u64,
        render_base: u64,
        output: &mut [f32],
    ) {
        if let Some(index) = self.master {
            for (frame, samples) in output.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let [mut left, mut right] = *samples;
                self.process_serial_master_frame(
                    &self.tracks[index],
                    timeline_start.saturating_add(frame as u64) as i64,
                    render_base + frame as u64,
                    &mut left,
                    &mut right,
                );
                *samples = [left, right];
            }
        }
        for sample in output {
            if !sample.is_finite() {
                self.output_nonfinite_samples_before_sanitization
                    .fetch_add(1, Ordering::Relaxed);
                *sample = 0.0;
            }
        }
    }

    pub(crate) fn can_render_static_tracks_parallel(&self) -> bool {
        (self.semantic_bundle.is_none() && self.master.is_none()
            || self.is_music_parallel_profile())
            && self.sends.is_empty()
            && self.port_routes.is_empty()
            && self.tracks.iter().all(|track| {
                track.hosted_chain.is_none()
                    && track.staged.is_none()
                    // General processor lanes are evaluated by the retained serial
                    // content-time path; they are not qualified worker-pool jobs.
                    && track.automation.is_empty()
                    && track.group_bus.is_none()
                    && track.route_tap.is_none()
                    && matches!(track.kind, TrackKind::Audio | TrackKind::Master)
                    && (!self.is_music_parallel_profile()
                        || track.processors.iter().all(|processor| {
                            matches!(processor.processor, CompiledProcessorKind::BuiltIn(_))
                        }))
            })
    }

    /// The complete worker chunk is recorded before any delayed node reads history.
    /// Use the prepared output lags, including Master, rather than the compile block size.
    pub(crate) fn retains_parallel_transport_history(&self, frames: usize) -> bool {
        !self.is_music_parallel_profile()
            || self.latency_plan.output_lags.iter().all(|lag| {
                frames
                    .checked_add(lag.load(Ordering::Acquire) as usize)
                    .is_some_and(|required| {
                        required <= crate::transport_map::maximum_retained_lag(0) as usize
                    })
            })
    }

    pub(crate) fn render_static_track_to_atomic(
        &self,
        track_index: usize,
        timeline_start: u64,
        render_base: u64,
        frames: usize,
        scratch: &[std::sync::atomic::AtomicU32],
    ) {
        let track_index =
            track_index + usize::from(self.master.is_some_and(|master| master <= track_index));
        let Some(track) = self.tracks.get(track_index) else {
            return;
        };
        if self.is_music_parallel_profile() {
            for frame in 0..frames {
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                let render_frame = render_base + frame as u64;
                let source_sample = self
                    .transport_map
                    .lookup(render_frame, track.input_lag.load(Ordering::Acquire))
                    .unwrap_or_else(|| {
                        crate::transport_map::TransportMap::signed_projection(
                            timeline_sample,
                            track.input_lag.load(Ordering::Relaxed),
                        )
                    });
                let (mut left, mut right) = (0.0, 0.0);
                track.render_source_sample_pre_fader(
                    SourceRenderTime {
                        timeline_sample,
                        source_sample,
                        render_frame,
                    },
                    self.note_chase_enabled.load(Ordering::Relaxed),
                    SourceRenderMode {
                        idle: self.timeline_idle.load(Ordering::Relaxed),
                        offline: false,
                    },
                    &mut left,
                    &mut right,
                );
                self.process_track_input_frame(
                    track,
                    timeline_sample,
                    render_frame,
                    &mut left,
                    &mut right,
                );
                let lag = track
                    .input_lag
                    .load(Ordering::Acquire)
                    .saturating_add(track.chain_latency.load(Ordering::Acquire));
                let mix_sample =
                    self.transport_map
                        .lookup(render_frame, lag)
                        .unwrap_or_else(|| {
                            crate::transport_map::TransportMap::signed_projection(
                                timeline_sample,
                                lag,
                            )
                        });
                track.apply_mix(mix_sample, &mut left, &mut right);
                let (left, right) = track.main_output_delay.process(left, right);
                scratch[frame * 2].store(left.to_bits(), Ordering::Relaxed);
                scratch[frame * 2 + 1].store(right.to_bits(), Ordering::Relaxed);
            }
            return;
        }
        for frame_offset in 0..frames {
            let sample = frame_offset * 2;
            let mut left = 0.0;
            let mut right = 0.0;
            if let Some(timeline_sample) = timeline_start
                .checked_add(frame_offset as u64)
                .and_then(|sample| i64::try_from(sample).ok())
            {
                let source_sample = timeline_sample
                    .saturating_sub(i64::from(track.input_lag.load(Ordering::Relaxed)));
                track.render_sample_pre_fader(
                    SourceRenderTime {
                        timeline_sample,
                        source_sample,
                        render_frame: timeline_start + frame_offset as u64,
                    },
                    self.tempo_at_sample(timeline_sample),
                    self.note_chase_enabled.load(Ordering::Relaxed),
                    SourceRenderMode {
                        idle: self.timeline_idle.load(Ordering::Relaxed),
                        offline: false,
                    },
                    &mut left,
                    &mut right,
                );
                track.apply_mix(timeline_sample, &mut left, &mut right);
            }
            // The worker publishes the whole track buffer through its done sequence after this
            // loop, so individual samples need atomicity but no per-sample ordering barrier.
            scratch[sample].store(left.to_bits(), Ordering::Relaxed);
            scratch[sample + 1].store(right.to_bits(), Ordering::Relaxed);
        }
    }

    fn render_block_impl(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        events: Option<&mut crate::event::RtEventReceiver>,
        transport: TransportRenderContext,
        master_sum_target: Option<usize>,
    ) -> Option<GraphRenderFailure> {
        self.render_block_impl_context(
            timeline_start,
            output,
            events,
            transport,
            master_sum_target,
            None,
        )
    }

    // None preserves direct-graph whole-block aging. Some(callback) belongs to the
    // Runtime physical callback, whose owner ages FIFO/overflow exactly once.
    fn render_block_impl_context(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        mut events: Option<&mut crate::event::RtEventReceiver>,
        transport: TransportRenderContext,
        master_sum_target: Option<usize>,
        callback: Option<CallbackQuantum>,
    ) -> Option<GraphRenderFailure> {
        let callback_event_base = callback.map(|callback| callback.offset);
        let event_base = callback_event_base.unwrap_or(0);
        let Some(_state_lease) = self.try_state_lease() else {
            output.fill(0.0);
            self.lease_fallback_blocks.fetch_add(1, Ordering::Relaxed);
            return None;
        };
        debug_assert_eq!(self.buffer_plan.frames_per_track, self.block_frames);
        debug_assert!(self.buffer_plan.bytes <= MAX_GRAPH_TRACK_SCRATCH_BYTES);
        let frames = output.len() / 2;
        if frames <= self.block_frames {
            // A callback within the compiled block is one native packet even
            // when a loop wrap splits it into several content intervals.
            let quantum = callback
                .filter(|callback| callback.frames <= self.block_frames)
                .unwrap_or(CallbackQuantum { offset: 0, frames });
            let failure = self.render_chunk(
                timeline_start,
                output,
                events.as_deref_mut(),
                event_base,
                transport,
                master_sum_target,
                quantum,
            );
            if callback_event_base.is_none()
                && frames != 0
                && let Some(receiver) = events
            {
                receiver.finish_callback();
            }
            return failure;
        }
        // A sandbox call carries at most `block_frames`. Longer renders are split
        // so staged plug-ins keep a constant latency; graphs without sandboxes
        // keep rendering the whole block at once.
        let mut offset = 0;
        let mut first_failure = None;
        while offset < frames {
            let chunk = (frames - offset).min(self.block_frames);
            let failure = self.render_chunk(
                timeline_start.saturating_add(offset as u64),
                &mut output[offset * 2..(offset + chunk) * 2],
                events.as_deref_mut(),
                event_base.saturating_add(offset),
                transport,
                master_sum_target,
                CallbackQuantum {
                    offset: 0,
                    frames: chunk,
                },
            );
            first_failure = first_failure.or(failure);
            offset += chunk;
        }
        if callback_event_base.is_none()
            && let Some(receiver) = events
        {
            receiver.finish_callback();
        }
        first_failure
    }

    /// Select once on a private, prepared graph before its first render. Skipped
    /// sources never write their initially silent post-fader planes; reusing a
    /// rendered graph would feed stale samples into the sends and group buses.
    pub(crate) fn select_stem_sources(&mut self, target: Option<usize>) {
        #[cfg(debug_assertions)]
        {
            debug_assert!(!self.stem_sources_selected, "select stem sources only once");
            debug_assert_eq!(
                self.last_rendered_timeline_sample.load(Ordering::Acquire),
                i64::MIN,
                "select stem sources before rendering"
            );
            self.stem_sources_selected = true;
        }
        // Pre-fader taps and plugin ports can read upstream of the solo gate.
        // Ordinary post-fader and implicit group sends use the same gates as
        // track_reaches_master_target. Keep the full PDC plan and summing order.
        let mut keep = vec![false; self.tracks.len()];
        for send in &self.sends {
            if send.pre_fader {
                keep[send.source] = true;
                keep[send.destination] = true;
            }
        }
        for route in &self.port_routes {
            keep[route.source_track] = true;
            keep[route.destination_track] = true;
        }
        for (index, keep) in keep.into_iter().enumerate() {
            if !keep
                && matches!(self.tracks[index].kind, TrackKind::Audio | TrackKind::Midi)
                && Some(index) != target
                && !self.track_reaches_master_target(index, target, self.tracks.len())
            {
                self.tracks[index].skip_stem_source = true;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn stem_source_skipped(&self, index: usize) -> bool {
        self.tracks[index].skip_stem_source
    }

    // Share output reachability between offline preparation and checked failures.
    // Follow compiled routes without allocation; the track count bounds cycles.
    fn track_reaches_master_target(
        &self,
        source: usize,
        target: Option<usize>,
        remaining: usize,
    ) -> bool {
        if remaining == 0
            || self
                .master
                .is_some_and(|master| self.tracks[master].mute.load(Ordering::Acquire))
        {
            return false;
        }
        let track = &self.tracks[source];
        let not_muted = !track.mute.load(Ordering::Acquire);
        let direct = not_muted && track.audible_by_solo.load(Ordering::Acquire);
        let post_send = not_muted && track.send_by_solo.load(Ordering::Acquire);
        if Some(source) == self.master
            || (direct
                && (target == Some(source) || (track.group_bus.is_none() && target.is_none())))
        {
            return true;
        }
        self.sends.iter().any(|send| {
            send.source == source
                && send.enabled
                && (if send.group_output {
                    // 描画と同じ規則: マスター出力を止められたグループバスへは、
                    // リターンSoloの間もメンバーが届く。
                    direct
                        || (post_send
                            && !self.tracks[send.destination]
                                .audible_by_solo
                                .load(Ordering::Acquire))
                } else {
                    post_send || send.pre_fader
                })
                && self.track_reaches_master_target(send.destination, target, remaining - 1)
        }) || self.port_routes.iter().any(|route| {
            route.source_track == source
                && route.enabled
                && (post_send
                    || matches!(route.source, RouteSource::Stage { .. })
                    || matches!(route.source, RouteSource::TrackOutput { pre_fader: true }))
                && self.track_reaches_master_target(route.destination_track, target, remaining - 1)
        })
    }

    fn relevant_render_failure<T>(
        &self,
        failure: Option<T>,
        track_index: usize,
        master_sum_target: Option<usize>,
    ) -> Option<T> {
        failure.filter(|_| {
            self.track_reaches_master_target(track_index, master_sum_target, self.tracks.len())
        })
    }

    fn staged_transport_subspans(
        &self,
        render_frame_base: u64,
        frames: usize,
        input_lag: u32,
        transport: TransportRenderContext,
    ) -> Option<(
        [float_plugin_sandbox::protocol_v2::SubspanRecord; 16],
        usize,
    )> {
        use float_plugin_sandbox::protocol_v2::SubspanRecord;
        let mut records = [SubspanRecord {
            frame_offset: 0,
            frames: 1,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0,
            tempo_f64_bits: 120.0_f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        }; 16];
        let mut count = 0;
        let mut previous: Option<crate::transport_map::TransportSnapshot> = None;
        for frame in 0..frames {
            let render_frame = render_frame_base.saturating_add(frame as u64);
            let content = self
                .transport_map
                .lookup_context(render_frame, input_lag)
                .or_else(|| {
                    let content_sample = self
                        .transport_map
                        .preroll_projection(render_frame, input_lag)?;
                    let beat_music = self.beat_at_sample(content_sample);
                    let beat_tick =
                        BeatTick::new((beat_music * TICKS_PER_QUARTER as f64).round() as i64)
                            .unwrap_or(BeatTick::ZERO);
                    let (signature, _) = meter_position(&self.meter_map, beat_tick);
                    let mut flags = TRANSPORT_FLAG_VALID;
                    if transport.playing {
                        flags |= TRANSPORT_FLAG_PLAYING;
                    }
                    if transport.recording {
                        flags |= TRANSPORT_FLAG_RECORDING;
                    }
                    if transport.loop_enabled && transport.loop_start < transport.loop_end {
                        flags |= TRANSPORT_FLAG_CYCLING;
                    }
                    Some(crate::transport_map::TransportSnapshot {
                        timeline_sample: content_sample,
                        musical: crate::transport_map::MusicalSnapshot {
                            beat: beat_music,
                            tempo: self.tempo_at_sample(content_sample),
                            signature_numerator: u32::from(signature.numerator()),
                            signature_denominator: u32::from(signature.denominator()),
                            flags,
                        },
                        loop_iteration: 0,
                    })
                })?;
            let contiguous = previous.is_some_and(|prior| {
                (prior.timeline_sample.checked_add(1) == Some(content.timeline_sample)
                    || (content.musical.flags & TRANSPORT_FLAG_PLAYING == 0
                        && prior.timeline_sample == content.timeline_sample))
                    && prior.musical.tempo.to_bits() == content.musical.tempo.to_bits()
                    && prior.musical.signature_numerator == content.musical.signature_numerator
                    && prior.musical.signature_denominator == content.musical.signature_denominator
                    && prior.musical.flags == content.musical.flags
                    && prior.loop_iteration == content.loop_iteration
            });
            if contiguous {
                records[count - 1].frames += 1;
            } else {
                if count == records.len() {
                    return None;
                }
                records[count] = SubspanRecord {
                    frame_offset: frame as u32,
                    frames: 1,
                    content_start: content.timeline_sample,
                    loop_iteration: content.loop_iteration,
                    beat_f64_bits: content.musical.beat.to_bits(),
                    tempo_f64_bits: content.musical.tempo.to_bits(),
                    signature_numerator: content.musical.signature_numerator,
                    signature_denominator: content.musical.signature_denominator,
                    transport_flags: content.musical.flags,
                    context_validity: 1,
                };
                count += 1;
            }
            previous = Some(content);
        }
        (count != 0).then_some((records, count))
    }

    /// Projects host musical time from the physical sample entering a stage.
    /// Packet delivery/epoch identity remains that of the current submission;
    /// neither the content sample nor a loop iteration is an IPC render offset.
    fn staged_transport_info(
        &self,
        mut info: float_plugin_sandbox::SandboxTransportInfo,
        first: float_plugin_sandbox::protocol_v2::SubspanRecord,
    ) -> float_plugin_sandbox::SandboxTransportInfo {
        info.project_time_samples = first.content_start;
        info.project_time_music = f64::from_bits(first.beat_f64_bits);
        info.tempo = f64::from_bits(first.tempo_f64_bits);
        info.time_sig_numerator = first.signature_numerator as i32;
        info.time_sig_denominator = first.signature_denominator as i32;
        info.flags = first.transport_flags;
        let beat_tick =
            BeatTick::new((info.project_time_music * TICKS_PER_QUARTER as f64).round() as i64)
                .unwrap_or(BeatTick::ZERO);
        let (_, bar_start) = meter_position(&self.meter_map, beat_tick);
        info.bar_position_music = bar_start as f64 / TICKS_PER_QUARTER as f64;
        info
    }

    pub(crate) fn record_render_time(
        &self,
        timeline_start: u64,
        frames: usize,
        transport: TransportRenderContext,
    ) -> u64 {
        self.last_rendered_timeline_sample.store(
            timeline_start
                .saturating_add((frames).saturating_sub(1) as u64)
                .min(i64::MAX as u64) as i64,
            Ordering::Release,
        );
        let timeline_start_signed = i64::try_from(timeline_start).unwrap_or(i64::MAX);
        self.transport_map.record_with_context(
            timeline_start_signed,
            frames,
            transport.transport_epoch,
            transport.playing,
            transport.loop_enabled && transport.loop_start < transport.loop_end,
            |sample| {
                let beat_music = self.beat_at_sample(sample);
                let beat_tick =
                    BeatTick::new((beat_music * TICKS_PER_QUARTER as f64).round() as i64)
                        .unwrap_or(BeatTick::ZERO);
                let (signature, _) = meter_position(&self.meter_map, beat_tick);
                let mut flags = TRANSPORT_FLAG_VALID;
                if transport.playing {
                    flags |= TRANSPORT_FLAG_PLAYING;
                }
                if transport.recording {
                    flags |= TRANSPORT_FLAG_RECORDING;
                }
                if transport.loop_enabled && transport.loop_start < transport.loop_end {
                    flags |= TRANSPORT_FLAG_CYCLING;
                }
                crate::transport_map::MusicalSnapshot {
                    beat: beat_music,
                    tempo: self.tempo_at_sample(sample),
                    signature_numerator: u32::from(signature.numerator()),
                    signature_denominator: u32::from(signature.denominator()),
                    flags,
                }
            },
        )
    }

    fn process_serial_master_frame(
        &self,
        master: &CompiledTrack,
        timeline_sample: i64,
        render_frame: u64,
        left: &mut f32,
        right: &mut f32,
    ) {
        self.process_track_input_frame(master, timeline_sample, render_frame, left, right);
        let lag = master
            .input_lag
            .load(Ordering::Acquire)
            .saturating_add(master.chain_latency.load(Ordering::Acquire));
        let mix_sample = self
            .transport_map
            .lookup(render_frame, lag)
            .unwrap_or_else(|| {
                crate::transport_map::TransportMap::signed_projection(timeline_sample, lag)
            });
        master.apply_mix(mix_sample, left, right);
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chunk(
        &self,
        timeline_start: u64,
        output: &mut [f32],
        mut events: Option<&mut crate::event::RtEventReceiver>,
        event_base: usize,
        transport: TransportRenderContext,
        master_sum_target: Option<usize>,
        quantum: CallbackQuantum,
    ) -> Option<GraphRenderFailure> {
        let offline = events.is_none();
        let render_frame_base =
            self.record_render_time(timeline_start, output.len() / 2, transport);
        let transport_info = self.transport_info(timeline_start, transport);
        for track in &self.tracks {
            track
                .native_automation_epoch
                .store(transport_info.timeline_epoch, Ordering::Release);
        }
        let block = BlockRenderContext {
            timeline_start,
            render_frame_base,
            frames: output.len() / 2,
            offline,
            transport: &transport_info,
            render_transport: transport,
            quantum_end: quantum.offset.saturating_add(output.len() / 2) >= quantum.frames,
        };
        // Before any event is queued for this chunk.
        self.prepare_foreign_quanta(quantum.offset == 0, offline);
        output.fill(0.0);
        let frames = output.len() / 2;
        assert!(
            frames <= MAX_HOSTED_BLOCK_FRAMES,
            "render block exceeds the compiled scratch capacity"
        );
        for track_scratch in &self.track_output_scratch {
            for sample in &track_scratch[..frames] {
                sample.store(0.0, 0.0);
            }
        }
        for track_scratch in &self.track_pre_fader_scratch {
            for sample in &track_scratch[..frames] {
                sample.store(0.0, 0.0);
            }
        }
        for track in &self.tracks {
            if track.skip_stem_source {
                continue;
            }
            if let Some(chain) = &track.hosted_chain
                && !chain.begin_block(frames)
            {
                // The adapter latches failed admission. Parameter staging and
                // process_checked cannot consume stale frames/audio from before it.
                // Leave live/timeline release bookkeeping unacknowledged as well.
                continue;
            }
            for sample in track.hosted_input_scratch.iter().take(frames) {
                sample.store(0.0, 0.0);
            }
            if track.live_midi_reset.load(Ordering::Acquire) == 1 && track.reset_live_midi(0) {
                let _ = track.live_midi_reset.compare_exchange(
                    1,
                    2,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                );
            }
        }
        if self.timeline_release_pending.load(Ordering::Acquire) {
            let mut pending = false;
            for track in &self.tracks {
                pending |= track.release_timeline_voices(0);
            }
            self.timeline_release_pending
                .store(pending, Ordering::Release);
        }
        let release_pending = self.timeline_release_pending.load(Ordering::Acquire);
        let mut first_failure = None;
        let idle = self.timeline_idle.load(Ordering::Relaxed) || release_pending;
        let mut receiver_blocked = false;
        for frame_offset in 0..frames {
            if !receiver_blocked && let Some(receiver) = events.as_deref_mut() {
                while let Some(peeked) = receiver
                    .peek()
                    .filter(|event| event.sample_offset as usize <= event_base + frame_offset)
                {
                    let event = BlockEvent {
                        sample_offset: peeked.sample_offset.saturating_sub(event_base as u32),
                        ..peeked
                    };
                    match self.try_stage_external_parameter_event(event) {
                        Some(false) => {
                            // One refusal per chunk, not once per remaining sample.
                            // FIFO/overflow still owns the event and physical-callback
                            // finish will age its offset for a later retry.
                            receiver_blocked = true;
                            break;
                        }
                        Some(true) => {
                            if let Some(event) = receiver.pop() {
                                #[cfg(all(test, feature = "test-clap-lifecycle"))]
                                crate::service::inline_clap_capture_gap_tests::hooks::popped(event);
                                #[cfg(not(all(test, feature = "test-clap-lifecycle")))]
                                let _ = event;
                            }
                        }
                        None => {
                            if let Some(event) = receiver.pop() {
                                #[cfg(all(test, feature = "test-clap-lifecycle"))]
                                crate::service::inline_clap_capture_gap_tests::hooks::popped(event);
                                self.apply_event(BlockEvent {
                                    sample_offset: event
                                        .sample_offset
                                        .saturating_sub(event_base as u32),
                                    ..event
                                });
                            }
                        }
                    }
                }
            }
            let Some(timeline_sample) = timeline_start.checked_add(frame_offset as u64) else {
                break;
            };
            let Ok(timeline_sample) = i64::try_from(timeline_sample) else {
                break;
            };
            let tempo = self.tempo_at_sample(timeline_sample);
            let render_frame = render_frame_base + frame_offset as u64;
            for (track_index, track) in self.tracks.iter().enumerate() {
                if !track.skip_stem_source
                    && matches!(track.kind, TrackKind::Audio | TrackKind::Midi)
                {
                    if track.hosted_chain.is_some() {
                        let (left, right) = track.render_hosted_input_sample(
                            timeline_sample,
                            &self.transport_map,
                            render_frame,
                            frame_offset,
                            self.note_chase_enabled.load(Ordering::Relaxed),
                            SourceRenderMode { idle, offline },
                        );
                        track.hosted_input_scratch[frame_offset].store(left, right);
                    } else if let Some(staged) = &track.staged {
                        let source_sample = self
                            .transport_map
                            .lookup(render_frame, track.input_lag.load(Ordering::Acquire))
                            .unwrap_or_else(|| {
                                crate::transport_map::TransportMap::signed_projection(
                                    timeline_sample,
                                    track.input_lag.load(Ordering::Relaxed),
                                )
                            });
                        track.render_staged_source_sample(
                            staged,
                            StagedSourceSampleContext {
                                transport_map: &self.transport_map,
                                time: SourceRenderTime {
                                    timeline_sample,
                                    source_sample,
                                    render_frame,
                                },
                                frame_offset,
                                frames,
                                tempo,
                                note_chase_enabled: self.note_chase_enabled.load(Ordering::Relaxed),
                                mode: SourceRenderMode { idle, offline },
                            },
                        );
                    } else {
                        let mut left = 0.0;
                        let mut right = 0.0;
                        let source_sample = self
                            .transport_map
                            .lookup(render_frame, track.input_lag.load(Ordering::Acquire))
                            .unwrap_or_else(|| {
                                crate::transport_map::TransportMap::signed_projection(
                                    timeline_sample,
                                    track.input_lag.load(Ordering::Relaxed),
                                )
                            });
                        track.render_source_sample_pre_fader(
                            SourceRenderTime {
                                timeline_sample,
                                source_sample,
                                render_frame,
                            },
                            self.note_chase_enabled.load(Ordering::Relaxed),
                            SourceRenderMode { idle, offline },
                            &mut left,
                            &mut right,
                        );
                        self.process_track_input_frame(
                            track,
                            timeline_sample,
                            render_frame,
                            &mut left,
                            &mut right,
                        );
                        let lag = track
                            .input_lag
                            .load(Ordering::Acquire)
                            .saturating_add(track.chain_latency.load(Ordering::Acquire));
                        let mix_sample = self
                            .transport_map
                            .lookup(render_frame, lag)
                            .unwrap_or_else(|| {
                                crate::transport_map::TransportMap::signed_projection(
                                    timeline_sample,
                                    lag,
                                )
                            });
                        self.publish_track_frame(
                            track_index,
                            frame_offset,
                            mix_sample,
                            left,
                            right,
                        );
                    }
                }
            }
        }
        for (track_index, track) in self.tracks.iter().enumerate() {
            if !track.skip_stem_source
                && matches!(track.kind, TrackKind::Audio | TrackKind::Midi)
                && track.hosted_chain.is_some()
            {
                let failure = self
                    .finish_hosted_track_to_scratch(track_index, timeline_start, frames)
                    .err();
                first_failure = first_failure.or(self.relevant_render_failure(
                    failure,
                    track_index,
                    master_sum_target,
                ));
            }
        }

        // Each selected source is rendered once. Tracks complete in routing order so a bus
        // or a plug-in output can feed later tracks without re-running any
        // stateful processor.
        for &track_index in &self.graph_ir.serial_order {
            let track = &self.tracks[track_index];
            if track.skip_stem_source {
                continue;
            }
            match track.kind {
                TrackKind::Audio | TrackKind::Midi => {
                    if track.staged.is_some() {
                        let failure = self.run_stages(track_index, &block);
                        first_failure = first_failure.or(self.relevant_render_failure(
                            failure,
                            track_index,
                            master_sum_target,
                        ));
                        self.finish_staged_track(track_index, timeline_start, frames, None);
                    }
                }
                TrackKind::Bus => {
                    let failure = self.render_bus(track_index, &block);
                    first_failure = first_failure.or(self.relevant_render_failure(
                        failure,
                        track_index,
                        master_sum_target,
                    ));
                }
                TrackKind::Master => {}
            }
        }

        for frame in 0..frames {
            let mut left = 0.0;
            let mut right = 0.0;
            if let Some(track_index) = master_sum_target {
                if let Some(samples) = self.track_output_scratch.get(track_index) {
                    (left, right) = samples[frame].load();
                }
            } else {
                for (track_index, track) in self.tracks.iter().enumerate() {
                    if track.group_bus.is_none()
                        && matches!(
                            track.kind,
                            TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
                        )
                    {
                        let (track_left, track_right) =
                            self.track_output_scratch[track_index][frame].load();
                        left += track_left;
                        right += track_right;
                    }
                }
            }
            if let Some(master_index) = self.master {
                let master = &self.tracks[master_index];
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                if master.hosted_chain.is_some() {
                    master.apply_hosted_input_automation(
                        timeline_sample,
                        &self.transport_map,
                        render_frame_base + frame as u64,
                        frame,
                    );
                    master.hosted_input_scratch[frame].store(left, right);
                } else if let Some(staged) = &master.staged {
                    master.apply_staged_foreign_automation(
                        master,
                        &self.transport_map,
                        staged,
                        render_frame_base + frame as u64,
                        timeline_sample,
                        frame,
                        frames,
                    );
                    master.process_staged_input_prefix(
                        staged,
                        &self.transport_map,
                        render_frame_base + frame as u64,
                        timeline_sample,
                        self.tempo_at_sample(timeline_sample),
                        &mut left,
                        &mut right,
                    );
                    crate::bus_stage::store(&staged.plane_left, frame, left);
                    crate::bus_stage::store(&staged.plane_right, frame, right);
                } else {
                    self.process_serial_master_frame(
                        master,
                        timeline_sample,
                        render_frame_base + frame as u64,
                        &mut left,
                        &mut right,
                    );
                    output[frame * 2] = left;
                    output[frame * 2 + 1] = right;
                }
            } else {
                output[frame * 2] = left;
                output[frame * 2 + 1] = right;
            }
        }
        if let Some(master_index) = self.master {
            let master = &self.tracks[master_index];
            if master.hosted_chain.is_some() {
                let failure = self
                    .finish_hosted_track_to_output(master_index, timeline_start, frames, output)
                    .err();
                first_failure = first_failure.or(self.relevant_render_failure(
                    failure,
                    master_index,
                    master_sum_target,
                ));
            } else if master.staged.is_some() {
                let failure = self.run_stages(master_index, &block);
                first_failure = first_failure.or(self.relevant_render_failure(
                    failure,
                    master_index,
                    master_sum_target,
                ));
                self.finish_staged_track(master_index, timeline_start, frames, Some(output));
            }
        }
        if transport.playing && !release_pending {
            for track in &self.tracks {
                track.resume_after_stop.store(false, Ordering::Release);
            }
        }
        for track in &self.tracks {
            let _ =
                track
                    .live_midi_reset
                    .compare_exchange(2, 0, Ordering::AcqRel, Ordering::Acquire);
        }
        for sample in output.iter_mut() {
            if !sample.is_finite() {
                self.output_nonfinite_samples_before_sanitization
                    .fetch_add(1, Ordering::Relaxed);
                *sample = 0.0;
            }
        }
        first_failure
    }

    /// Mixes a bus track's sends and plug-in routes, then runs its chain.
    fn render_bus(
        &self,
        track_index: usize,
        block: &BlockRenderContext<'_>,
    ) -> Option<GraphRenderFailure> {
        let BlockRenderContext {
            timeline_start,
            render_frame_base,
            frames,
            ..
        } = *block;
        let track = &self.tracks[track_index];
        for frame in 0..frames {
            let mut left = 0.0;
            let mut right = 0.0;
            for send in &self.sends {
                if send.enabled && send.destination == track_index {
                    // グループの暗黙経路は直接出力そのもの。Soloで止められた
                    // メンバーはグループバスにも届けない（ユーザーのセンドは別）。
                    // ただしリターンSoloでグループバス自身のマスター出力が止まっている
                    // 間は、グループのセンドがリターンへ届くようにメンバーを流し続ける。
                    let group_silenced = send.group_output && {
                        let source = &self.tracks[send.source];
                        !source.audible_by_solo.load(Ordering::Acquire)
                            && !(source.send_by_solo.load(Ordering::Acquire)
                                && !track.audible_by_solo.load(Ordering::Acquire))
                    };
                    let source = if send.pre_fader {
                        &self.track_pre_fader_scratch[send.source]
                    } else {
                        &self.track_send_output_scratch[send.source]
                    };
                    let (source_left, source_right) = source[frame].load();
                    let (source_left, source_right) = send.delay.process(source_left, source_right);
                    if !group_silenced {
                        left += source_left * send.gain;
                        right += source_right * send.gain;
                    }
                }
            }
            for route in &self.port_routes {
                if route.destination_track == track_index
                    && matches!(route.destination, RouteDestination::TrackInput)
                {
                    let (route_left, route_right) = self.route_sample(route, frame);
                    left += route_left;
                    right += route_right;
                }
            }
            let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
            if track.hosted_chain.is_some() {
                track.apply_hosted_input_automation(
                    timeline_sample,
                    &self.transport_map,
                    render_frame_base + frame as u64,
                    frame,
                );
                track.hosted_input_scratch[frame].store(left, right);
            } else if let Some(staged) = &track.staged {
                track.process_staged_input_prefix(
                    staged,
                    &self.transport_map,
                    render_frame_base + frame as u64,
                    timeline_sample,
                    self.tempo_at_sample(timeline_sample),
                    &mut left,
                    &mut right,
                );
                crate::bus_stage::store(&staged.plane_left, frame, left);
                crate::bus_stage::store(&staged.plane_right, frame, right);
            } else {
                let lag = track
                    .input_lag
                    .load(Ordering::Acquire)
                    .saturating_add(track.chain_latency.load(Ordering::Acquire));
                let mix_sample = self
                    .transport_map
                    .lookup(render_frame_base + frame as u64, lag)
                    .unwrap_or_else(|| {
                        crate::transport_map::TransportMap::signed_projection(timeline_sample, lag)
                    });
                self.process_track_input_frame(
                    track,
                    timeline_sample,
                    render_frame_base + frame as u64,
                    &mut left,
                    &mut right,
                );
                self.publish_track_frame(track_index, frame, mix_sample, left, right);
            }
        }
        if track.hosted_chain.is_some() {
            return self
                .finish_hosted_track_to_scratch(track_index, timeline_start, frames)
                .err();
        } else if track.staged.is_some() {
            if let Some(staged) = &track.staged {
                // Automation for the sandboxes on a bus is queued per frame, as the
                // per-sample source render does for audio and MIDI tracks.
                for frame in 0..frames {
                    let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                    track.apply_staged_foreign_automation(
                        track,
                        &self.transport_map,
                        staged,
                        render_frame_base + frame as u64,
                        timeline_sample,
                        frame,
                        frames,
                    );
                }
            }
            let failure = self.run_stages(track_index, block);
            self.finish_staged_track(track_index, timeline_start, frames, None);
            return failure;
        }
        None
    }

    /// Stores one pre-fader frame and its mixed result for sends and the master.
    ///
    /// A track that feeds a plug-in bus route keeps its source lag as small as
    /// the routes require, so its taps stay early enough to align with their
    /// destinations. Its published frames are then delayed to the common output
    /// lag, and the fader is evaluated at the time the frame is heard.
    fn publish_track_frame(
        &self,
        track_index: usize,
        frame: usize,
        timeline_sample: i64,
        mut left: f32,
        mut right: f32,
    ) {
        let track = &self.tracks[track_index];
        let direct_audible = track.audible_by_solo.load(Ordering::Acquire);
        let Some(tap) = &track.route_tap else {
            self.track_pre_fader_scratch[track_index][frame].store(left, right);
            track.apply_send_mix(timeline_sample, &mut left, &mut right);
            self.track_send_output_scratch[track_index][frame].store(left, right);
            if !direct_audible {
                (left, right) = (0.0, 0.0);
            }
            let (left, right) = track.main_output_delay.process(left, right);
            self.track_output_scratch[track_index][frame].store(left, right);
            return;
        };
        tap.pre_fader[frame].store(left, right);
        let (pre_left, pre_right) = tap.pre_delay.process(left, right);
        self.track_pre_fader_scratch[track_index][frame].store(pre_left, pre_right);
        track.apply_send_mix(
            timeline_sample.saturating_add(i64::from(tap.pre_delay.delay())),
            &mut left,
            &mut right,
        );
        self.track_send_output_scratch[track_index][frame].store(left, right);
        tap.post_fader[frame].store(left, right);
        let (post_left, post_right) = tap.post_delay.process(left, right);
        let (post_left, post_right) = track.main_output_delay.process(post_left, post_right);
        if direct_audible {
            self.track_output_scratch[track_index][frame].store(post_left, post_right);
        } else {
            self.track_output_scratch[track_index][frame].store(0.0, 0.0);
        }
    }

    /// Reads one frame of a plug-in bus route after conversion, delay and gain.
    ///
    /// Called exactly once per frame per route, so the route delay advances in
    /// step with the timeline even while the route is disabled.
    fn route_sample(&self, route: &CompiledPortRoute, frame: usize) -> (f32, f32) {
        let (left, right) = match route.source {
            RouteSource::TrackOutput { pre_fader } => {
                match &self.tracks[route.source_track].route_tap {
                    Some(tap) if pre_fader => tap.pre_fader[frame].load(),
                    Some(tap) => tap.post_fader[frame].load(),
                    None => (0.0, 0.0),
                }
            }
            RouteSource::Stage {
                segment, output, ..
            } => match self.tracks[route.source_track]
                .staged
                .as_ref()
                .map(|staged| &staged.segments[segment])
            {
                Some(StageSegment::Foreign(stage)) => {
                    let bus = &stage.aligned[output];
                    let left = crate::bus_stage::load(bus.left(), frame);
                    let right = if bus.channels() == 2 {
                        crate::bus_stage::load(bus.right(), frame)
                    } else {
                        0.0
                    };
                    (left, right)
                }
                _ => (0.0, 0.0),
            },
        };
        let (left, right) = match route.channel_mode {
            PluginBusChannelMode::Native => (left, right),
            PluginBusChannelMode::MonoToStereo => (left, left),
            PluginBusChannelMode::StereoToMono => {
                let mono = (left + right) * 0.5;
                (mono, mono)
            }
        };
        let (left, right) = route.delay.process(left, right);
        if route.enabled {
            (left * route.gain, right * route.gain)
        } else {
            (0.0, 0.0)
        }
    }

    /// Whether a staged foreign processor assembles one packet per host
    /// callback. Strict-subspan helpers keep their variable-interval protocol,
    /// and Legacy keeps its original per-interval submissions.
    fn foreign_stage_accumulates(&self, stage: &ForeignStage, offline: bool) -> bool {
        let qualification = stage.chain.subspan_qualification();
        !offline
            && self.semantic_bundle.is_some()
            && !(qualification.strict_context
                && qualification.variable_frames
                && qualification.prepared_frames as usize == stage.chain.block_frames())
    }

    /// Rebases this chunk's queued events onto each open native quantum.
    fn prepare_foreign_quanta(&self, callback_start: bool, offline: bool) {
        for track in &self.tracks {
            let Some(staged) = &track.staged else {
                continue;
            };
            for segment in &staged.segments {
                let StageSegment::Foreign(stage) = segment else {
                    continue;
                };
                if !self.foreign_stage_accumulates(stage, offline) {
                    continue;
                }
                let open = stage.open_frames.load(Ordering::Relaxed);
                if callback_start && open != 0 {
                    // The previous callback's final interval was not rendered
                    // (lease fallback). Publish what was assembled so packet
                    // and receipt counts, and thus the FIFO delay, stay exact.
                    stage.publish_quantum(open);
                }
                stage
                    .chain
                    .set_event_offset_base(stage.open_frames.load(Ordering::Relaxed) as u32);
            }
        }
    }

    /// Runs a staged track chain on its plane, from the first sandbox onward.
    fn run_stages(
        &self,
        track_index: usize,
        block: &BlockRenderContext<'_>,
    ) -> Option<GraphRenderFailure> {
        let BlockRenderContext {
            timeline_start,
            render_frame_base,
            frames,
            offline,
            transport,
            render_transport,
            quantum_end,
        } = *block;
        use crate::bus_stage::{load, store};
        let track = &self.tracks[track_index];
        let Some(staged) = &track.staged else {
            return None;
        };
        let mut first_failure = None;
        for (segment_index, segment) in staged.segments.iter().enumerate() {
            match segment {
                StageSegment::BuiltIn { start, end } => {
                    for (relative, processor) in track.processors[*start..*end].iter().enumerate() {
                        if processor.is_bypassed() && processor.bypass_delay.is_none() {
                            continue;
                        }
                        processor.process_planar_block(
                            &staged.plane_left,
                            &staged.plane_right,
                            frames,
                            |frame| {
                                let timeline_sample = timeline_start
                                    .saturating_add(frame as u64)
                                    .min(i64::MAX as u64)
                                    as i64;
                                for lane in track
                                    .automation
                                    .iter()
                                    .filter(|lane| lane.processor == start + relative)
                                {
                                    let lag =
                                        track.input_lag.load(Ordering::Acquire).saturating_add(
                                            chain_prefix_latency(track, lane.processor),
                                        );
                                    let content_sample = self
                                        .transport_map
                                        .lookup(render_frame_base.saturating_add(frame as u64), lag)
                                        .unwrap_or_else(|| {
                                            crate::transport_map::TransportMap::signed_projection(
                                                timeline_sample,
                                                lag,
                                            )
                                        });
                                    if let Ok(content_sample) = u64::try_from(content_sample)
                                        && let Some(value) = lane.rendered_value(content_sample)
                                    {
                                        processor.set_parameter_rt(None, &lane.parameter, value, 0);
                                    }
                                }
                                let lag = track
                                    .input_lag
                                    .load(Ordering::Acquire)
                                    .saturating_add(chain_prefix_latency(track, start + relative));
                                let tempo = self
                                    .transport_map
                                    .lookup_context(
                                        render_frame_base.saturating_add(frame as u64),
                                        lag,
                                    )
                                    .map(|snapshot| snapshot.musical.tempo)
                                    .unwrap_or_else(|| {
                                        self.tempo_at_sample(
                                            crate::transport_map::TransportMap::signed_projection(
                                                timeline_sample,
                                                lag,
                                            ),
                                        )
                                    });
                                processor.set_tempo(tempo);
                            },
                        );
                    }
                }
                StageSegment::Foreign(stage) => {
                    // A native packet spans the whole host callback. Earlier loop
                    // intervals of this callback are already assembled at `open`.
                    let mut open = stage.open_frames.load(Ordering::Relaxed);
                    let accumulating = self.foreign_stage_accumulates(stage, offline);
                    if accumulating
                        && open != 0
                        && open.saturating_add(frames)
                            > stage
                                .chain
                                .block_frames()
                                .min(stage.inputs.first().map_or(usize::MAX, |bus| bus.frames()))
                    {
                        stage.publish_quantum(open);
                        open = 0;
                    }
                    let accumulate = accumulating && (open != 0 || !quantum_end);
                    let base = if accumulate { open } else { 0 };
                    let processor = &track.processors[stage.processor];
                    let bypassed = processor.is_bypassed();
                    let control_only = bypassed && processor.bypass_delay.is_none();
                    for (position, bus) in stage.inputs.iter().enumerate() {
                        for frame in 0..frames {
                            let (mut left, mut right) = if Some(position) == stage.main_input {
                                (
                                    load(&staged.plane_left, frame),
                                    load(&staged.plane_right, frame),
                                )
                            } else {
                                (0.0, 0.0)
                            };
                            for route in &self.port_routes {
                                if route.destination_track == track_index
                                    && matches!(
                                        route.destination,
                                        RouteDestination::Stage { segment, input, .. }
                                            if segment == segment_index && input == position
                                    )
                                {
                                    let (route_left, route_right) = self.route_sample(route, frame);
                                    left += route_left;
                                    right += route_right;
                                }
                            }
                            // Advance route delays even on control-only blocks, but
                            // never feed the bypassed effect's tail.
                            if control_only {
                                (left, right) = (0.0, 0.0);
                            }
                            store(bus.left(), base + frame, left);
                            if bus.channels() == 2 {
                                store(bus.right(), base + frame, right);
                            }
                        }
                    }
                    let processor_failure = GraphRenderFailure::Processor(processor.instance_id);
                    // Even idle RT blocks stage MIDI (pitch-bend range) and parameters.
                    // Without a submission the input slot stays Writing and blocks capture.
                    // Offline graphs need wet processing only for the delayed dry path.
                    // With a dry delay, keep processing the wet path even while muted.
                    // Input buses already hold the original plane, so the plane can
                    // retain delayed dry without another scratch allocation.
                    if let Some(delay) = &processor.bypass_delay {
                        for frame in 0..frames {
                            let (left, right) = delay.process(
                                load(&staged.plane_left, frame),
                                load(&staged.plane_right, frame),
                            );
                            if bypassed {
                                store(&staged.plane_left, frame, left);
                                store(&staged.plane_right, frame, right);
                            }
                        }
                    }
                    let blocked =
                        stage.chain.recovery_pending() && !stage.chain.recovery_admits_submission();
                    // A fixed native packet can acquire its first control after
                    // a loop wrap. Keep its prefix until the callback ends.
                    if control_only
                        && (offline
                            || blocked
                            || ((!accumulate || quantum_end)
                                && !stage
                                    .chain
                                    .needs_bypass_submission(transport.timeline_epoch)))
                    {
                        stage.abandon_quantum();
                        if !offline && !stage.discard_prior_receipt.load(Ordering::Relaxed) {
                            stage.discard_bypassed_audio();
                        }
                        // A bypassed instance passes the plane through untouched. Its
                        // buses are silent, so routes tapping them must not replay the
                        // last block the instance produced.
                        for bus in &stage.aligned {
                            for frame in 0..frames {
                                store(bus.left(), frame, 0.0);
                                if bus.channels() == 2 {
                                    store(bus.right(), frame, 0.0);
                                }
                            }
                        }
                        continue;
                    }
                    let input_lag = track
                        .input_lag
                        .load(Ordering::Acquire)
                        .saturating_add(chain_prefix_latency(track, stage.processor));
                    let qualification = stage.chain.subspan_qualification();
                    let qualified = qualification.strict_context
                        && qualification.variable_frames
                        && qualification.prepared_frames as usize == stage.chain.block_frames();
                    if blocked {
                        stage.abandon_quantum();
                        for sample in &staged.plane_left {
                            sample.store(0, Ordering::Relaxed);
                        }
                        for sample in &staged.plane_right {
                            sample.store(0, Ordering::Relaxed);
                        }
                        for segment in staged.segments.iter().skip(segment_index) {
                            if let StageSegment::Foreign(dependent) = segment {
                                let _ = dependent
                                    .chain
                                    .defer_context_interval(frames, &dependent.outputs);
                                for buses in [&dependent.outputs, &dependent.aligned] {
                                    for bus in buses.iter() {
                                        for frame in 0..frames {
                                            store(bus.left(), frame, 0.0);
                                            if bus.channels() == 2 {
                                                store(bus.right(), frame, 0.0);
                                            }
                                        }
                                    }
                                }
                                for sample in &dependent.previous_left {
                                    sample.store(0, Ordering::Relaxed);
                                }
                                for sample in &dependent.previous_right {
                                    sample.store(0, Ordering::Relaxed);
                                }
                            }
                        }
                        first_failure.get_or_insert(processor_failure);
                        break;
                    }
                    if stage.chain.recovery_ready()
                        && stage.recovery_fifo_pending.swap(false, Ordering::AcqRel)
                    {
                        let priming = stage.chain.recovery_priming_frames().min(stage.fifo_delay);
                        for fifos in &stage.fifos {
                            for fifo in fifos {
                                fifo.clear_after_gap(stage.fifo_delay, stage.fifo_delay - priming);
                            }
                        }
                    }
                    let accepted_latency = track.processors[stage.processor].latency_samples();
                    let before_latency = sandbox_latency(&stage.chain, self.block_frames);
                    let committed_changed = stage
                        .committed_latency
                        .swap(accepted_latency, Ordering::Relaxed)
                        != accepted_latency;
                    let native_transport = if self.semantic_bundle.is_some() && !qualified {
                        // Native adapters are not thereby variable-subspan qualified.
                        // Project the first input sample only; fixed-quantum cycle
                        // assembly must preserve later boundaries separately.
                        let Some((records, _)) = self.staged_transport_subspans(
                            render_frame_base,
                            1,
                            input_lag,
                            render_transport,
                        ) else {
                            stage.abandon_quantum();
                            self.invalidate_refused_staged_chain(staged, segment_index, frames);
                            first_failure.get_or_insert(processor_failure);
                            break;
                        };
                        self.staged_transport_info(*transport, records[0])
                    } else {
                        *transport
                    };
                    let (block, offline_failed) = if qualified {
                        let Some((records, count)) = self.staged_transport_subspans(
                            render_frame_base,
                            frames,
                            input_lag,
                            render_transport,
                        ) else {
                            self.invalidate_refused_staged_chain(staged, segment_index, frames);
                            first_failure.get_or_insert(processor_failure);
                            break;
                        };
                        stage.chain.push_transport_info(
                            self.staged_transport_info(*transport, records[0]),
                        );
                        let Some(context) = stage.chain.prepare_block_context(
                            frames,
                            native_transport.timeline_epoch,
                            self.generation,
                            0, // Known legacy processor-state identity; never a vendor qualification.
                        ) else {
                            self.invalidate_refused_staged_chain(staged, segment_index, frames);
                            first_failure.get_or_insert(processor_failure);
                            break;
                        };
                        let subspans = &records[..count];
                        if offline {
                            match stage.chain.process_bus_buffers_offline_block_checked_with_context_and_subspans(
                                frames, &stage.inputs, &stage.outputs, context, subspans,
                            ) {
                                Ok(float_plugin_sandbox::SandboxOfflineBlockOutcome::Ready(block)
                                    | float_plugin_sandbox::SandboxOfflineBlockOutcome::Priming(block)) => (block, false),
                                Err(_) => {
                                    if !bypassed {
                                        first_failure.get_or_insert(processor_failure);
                                    }
                                    for bus in &stage.outputs {
                                        for frame in 0..bus.frames() {
                                            store(bus.left(), frame, 0.0);
                                            if bus.channels() == 2 { store(bus.right(), frame, 0.0); }
                                        }
                                    }
                                    (float_plugin_sandbox::SandboxBusBlock { output_frames: frames, ready: false }, true)
                                }
                            }
                        } else {
                            (
                                stage
                                    .chain
                                    .process_bus_buffers_rt_block_with_context_and_subspans(
                                        frames,
                                        &stage.inputs,
                                        &stage.outputs,
                                        context,
                                        subspans,
                                    ),
                                false,
                            )
                        }
                    } else if accumulate {
                        if open == 0 {
                            // Consume the previous packet's receipt where a whole
                            // callback would submit. One packet carries the
                            // input-content context of its first sample; cycle
                            // bounds let the processor place a wrap inside it.
                            stage.chain.push_transport_info(native_transport);
                            (
                                stage.chain.consume_bus_buffers_rt_receipt(&stage.outputs),
                                false,
                            )
                        } else {
                            (
                                float_plugin_sandbox::SandboxBusBlock {
                                    output_frames: 0,
                                    ready: false,
                                },
                                false,
                            )
                        }
                    } else if offline {
                        // Native Music uses input-content time without claiming strict
                        // subspan qualification; Legacy keeps its original context.
                        stage.chain.push_transport_info(native_transport);
                        #[cfg(debug_assertions)]
                        foreign_stage_trace::record(
                            track.processors[stage.processor].instance_id,
                            timeline_start,
                            frames,
                        );
                        match stage.chain.process_bus_buffers_offline_block_checked(
                            frames,
                            &stage.inputs,
                            &stage.outputs,
                        ) {
                            Ok(
                                float_plugin_sandbox::SandboxOfflineBlockOutcome::Ready(block)
                                | float_plugin_sandbox::SandboxOfflineBlockOutcome::Priming(block),
                            ) => (block, false),
                            Err(_) => {
                                // A continuously bypassed stage renders only its
                                // delayed dry path; Legacy never runs it at all.
                                if !bypassed {
                                    first_failure.get_or_insert(processor_failure);
                                }
                                for bus in &stage.outputs {
                                    for frame in 0..bus.frames() {
                                        store(bus.left(), frame, 0.0);
                                        if bus.channels() == 2 {
                                            store(bus.right(), frame, 0.0);
                                        }
                                    }
                                }
                                (
                                    float_plugin_sandbox::SandboxBusBlock {
                                        output_frames: frames,
                                        ready: false,
                                    },
                                    true,
                                )
                            }
                        }
                    } else {
                        #[cfg(debug_assertions)]
                        foreign_stage_trace::record(
                            track.processors[stage.processor].instance_id,
                            timeline_start,
                            frames,
                        );
                        (
                            stage.chain.process_bus_buffers_rt_block_with_transport(
                                frames,
                                &stage.inputs,
                                &stage.outputs,
                                Some(&native_transport),
                            ),
                            false,
                        )
                    };
                    let isolate = committed_changed
                        || before_latency != accepted_latency
                        || sandbox_latency(&stage.chain, self.block_frames) != accepted_latency;
                    if isolate {
                        // Report the exact block that loses wet audio. A final latency
                        // read misses A -> B -> A and can blame a change after the last block.
                        if offline && !bypassed {
                            first_failure.get_or_insert(GraphRenderFailure::LatencyChanged(
                                processor.instance_id,
                            ));
                        }
                        stage.awaiting_fresh_ready.store(true, Ordering::Relaxed);
                        for fifos in &stage.fifos {
                            for fifo in fifos {
                                fifo.clear_samples();
                            }
                        }
                    }
                    let waiting = stage.awaiting_fresh_ready.load(Ordering::Relaxed);
                    if waiting && !isolate && block.ready {
                        stage.awaiting_fresh_ready.store(false, Ordering::Relaxed);
                    }
                    // A replacement FIFO already holds one new quantum of silence.
                    // The adopted child's last receipt belongs to the old FIFO.
                    let output_frames = if stage.discard_prior_receipt.load(Ordering::Relaxed) {
                        stage.discard_prior_receipt.store(false, Ordering::Relaxed);
                        0
                    } else {
                        block.output_frames
                    };
                    for (position, fifos) in stage.fifos.iter().enumerate() {
                        let bus = &stage.outputs[position];
                        for frame in 0..output_frames.min(bus.frames()) {
                            let (left, right) = if isolate || (waiting && !block.ready) {
                                (0.0, 0.0)
                            } else if block.ready && !stage.chain.recovery_pending() {
                                let left = load(bus.left(), frame);
                                let right = if bus.channels() == 2 {
                                    load(bus.right(), frame)
                                } else {
                                    left
                                };
                                (left, right)
                            } else if stage.chain.recovery_pending() {
                                (0.0, 0.0)
                            } else if !offline_failed && Some(position) == stage.main_output {
                                (
                                    load(&stage.previous_left, frame),
                                    load(&stage.previous_right, frame),
                                )
                            } else {
                                (0.0, 0.0)
                            };
                            fifos[0].push(left);
                            fifos[1].push(right);
                        }
                    }
                    if !accumulate {
                        stage.remember_dry(frames);
                    } else if quantum_end {
                        #[cfg(debug_assertions)]
                        foreign_stage_trace::record(
                            track.processors[stage.processor].instance_id,
                            timeline_start,
                            open + frames,
                        );
                        stage.publish_quantum(open + frames);
                    } else {
                        stage.open_frames.store(open + frames, Ordering::Relaxed);
                    }
                    for (position, fifos) in stage.fifos.iter().enumerate() {
                        let bus = &stage.aligned[position];
                        for frame in 0..frames {
                            store(bus.left(), frame, fifos[0].pop());
                            let right = fifos[1].pop();
                            if bus.channels() == 2 {
                                store(bus.right(), frame, right);
                            }
                        }
                    }
                    for frame in 0..frames {
                        let (left, right) = match stage.main_output {
                            Some(main) => {
                                let bus = &stage.aligned[main];
                                let left = load(bus.left(), frame);
                                let right = if bus.channels() == 2 {
                                    load(bus.right(), frame)
                                } else {
                                    left
                                };
                                (left, right)
                            }
                            None => (0.0, 0.0),
                        };
                        if !bypassed {
                            store(&staged.plane_left, frame, left);
                            store(&staged.plane_right, frame, right);
                        }
                    }
                    // The next submission returns this packet's wet output. Restart
                    // with a silent FIFO and discard that audio, not the DSP receipt.
                    if control_only {
                        stage.discard_bypassed_audio();
                    }
                    if bypassed {
                        for bus in &stage.aligned {
                            for frame in 0..frames {
                                store(bus.left(), frame, 0.0);
                                if bus.channels() == 2 {
                                    store(bus.right(), frame, 0.0);
                                }
                            }
                        }
                    }
                }
            }
        }
        first_failure
    }

    fn invalidate_refused_staged_chain(
        &self,
        staged: &StagedChain,
        failing_segment: usize,
        rejected_frames: usize,
    ) {
        use crate::bus_stage::store;
        for sample in &staged.plane_left {
            sample.store(0, Ordering::Relaxed);
        }
        for sample in &staged.plane_right {
            sample.store(0, Ordering::Relaxed);
        }
        for (segment_index, segment) in staged.segments.iter().enumerate().skip(failing_segment) {
            if let StageSegment::Foreign(stage) = segment {
                // Preserve strict rejection for the stage that refused the
                // interval; only later dependent stages may defer it.
                let _ = if segment_index == failing_segment {
                    stage
                        .chain
                        .reject_context_interval(rejected_frames, &stage.outputs)
                } else {
                    stage
                        .chain
                        .defer_context_interval(rejected_frames, &stage.outputs)
                };
                for buses in [&stage.outputs, &stage.aligned] {
                    for bus in buses.iter() {
                        for frame in 0..bus.frames() {
                            store(bus.left(), frame, 0.0);
                            if bus.channels() == 2 {
                                store(bus.right(), frame, 0.0);
                            }
                        }
                    }
                }
                for sample in &stage.previous_left {
                    sample.store(0, Ordering::Relaxed);
                }
                for sample in &stage.previous_right {
                    sample.store(0, Ordering::Relaxed);
                }
                stage.recovery_fifo_pending.store(true, Ordering::Release);
            }
        }
    }

    /// Applies the fader stage to a staged plane and publishes the result.
    fn finish_staged_track(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        mut output: Option<&mut [f32]>,
    ) {
        let track = &self.tracks[track_index];
        let Some(staged) = &track.staged else {
            return;
        };
        for frame in 0..frames {
            let mut left = crate::bus_stage::load(&staged.plane_left, frame);
            let mut right = crate::bus_stage::load(&staged.plane_right, frame);
            let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
            match output.as_deref_mut() {
                Some(output) => {
                    track.apply_mix(timeline_sample, &mut left, &mut right);
                    output[frame * 2] = left;
                    output[frame * 2 + 1] = right;
                }
                None => {
                    self.publish_track_frame(track_index, frame, timeline_sample, left, right);
                }
            }
        }
    }

    fn finish_hosted_track_to_scratch(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
    ) -> Result<(), GraphRenderFailure> {
        let track = &self.tracks[track_index];
        let Some(chain) = &track.hosted_chain else {
            return Ok(());
        };
        let _ = chain.set_input_block(
            track.hosted_input_scratch[..frames]
                .iter()
                .map(AtomicStereoSample::load),
        );
        if let Err(failure) = chain.process_checked() {
            for frame in 0..frames {
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                self.publish_track_frame(track_index, frame, timeline_sample, 0.0, 0.0);
            }
            return Err(self.hosted_chain_failure(track_index, failure));
        }
        for frame in 0..frames {
            if let Some((left, right)) = chain.output_frame(frame) {
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                self.publish_track_frame(track_index, frame, timeline_sample, left, right);
            }
        }
        Ok(())
    }

    fn finish_hosted_track_to_output(
        &self,
        track_index: usize,
        timeline_start: u64,
        frames: usize,
        output: &mut [f32],
    ) -> Result<(), GraphRenderFailure> {
        let track = &self.tracks[track_index];
        let Some(chain) = &track.hosted_chain else {
            return Ok(());
        };
        let _ = chain.set_input_block(
            track.hosted_input_scratch[..frames]
                .iter()
                .map(AtomicStereoSample::load),
        );
        if let Err(failure) = chain.process_checked() {
            output.fill(0.0);
            return Err(self.hosted_chain_failure(track_index, failure));
        }
        for frame in 0..frames {
            if let Some((mut left, mut right)) = chain.output_frame(frame) {
                let timeline_sample = timeline_start.saturating_add(frame as u64) as i64;
                track.apply_mix(timeline_sample, &mut left, &mut right);
                output[frame * 2] = left;
                output[frame * 2 + 1] = right;
            }
        }
        Ok(())
    }

    fn hosted_chain_failure(
        &self,
        track_index: usize,
        failure: RetainedChainFailure,
    ) -> GraphRenderFailure {
        let track = &self.tracks[track_index];
        if let Some(index) = failure.processor_index
            && let Some(processor) = track.processors.iter().find(|processor| {
                matches!(&processor.processor, CompiledProcessorKind::Hosted { chain_index, .. } if *chain_index == index)
            })
        {
            return GraphRenderFailure::Processor(processor.instance_id);
        }
        GraphRenderFailure::HostedChain {
            track: track.id,
            failure,
        }
    }

    #[cfg(test)]
    pub(crate) fn automation_write_state_for_test(&self, target: &AutomationTarget) -> Option<u8> {
        match target {
            AutomationTarget::TrackFader { track } | AutomationTarget::TrackPan { track } => {
                let kind = if matches!(target, AutomationTarget::TrackFader { .. }) {
                    CompiledTrackParamKind::Fader
                } else {
                    CompiledTrackParamKind::Pan
                };
                self.tracks
                    .iter()
                    .find(|t| t.id == *track)?
                    .track_automation
                    .iter()
                    .find(|lane| lane.kind == kind)
                    .map(|lane| lane.values.write_state.load(Ordering::Acquire))
            }
            AutomationTarget::Plugin {
                instance_id,
                param_id,
                ..
            } => self.tracks.iter().find_map(|track| {
                let index = track
                    .processors
                    .iter()
                    .position(|p| p.instance_id == *instance_id)?;
                track
                    .automation
                    .iter()
                    .find(|lane| lane.processor == index && lane.parameter == *param_id)
                    .map(|lane| lane.values.write_state.load(Ordering::Acquire))
            }),
        }
    }

    // Service admission and callback consumption share the same bounded check.
    // Recheck after graph adoption: a queued gesture must not reach an unrelated
    // processor, latency control, or unsupported semantic profile.
    pub(crate) fn accepts_music_automation_event(&self, event: BlockEvent) -> bool {
        if !self.is_music_parallel_profile() {
            return false;
        }
        match event.event {
            RtEvent::SetParam {
                track,
                parameter,
                value,
                write: Some(write),
            } => {
                let valid = match parameter {
                    RtTrackParameter::GainDb => {
                        float_core::is_track_gain_db_valid(value)
                            || (write == AutomationWrite::TouchEnd && value.is_finite())
                    }
                    RtTrackParameter::Pan => (-1.0..=1.0).contains(&value),
                };
                valid
                    && matches!(write, AutomationWrite::Touch | AutomationWrite::TouchEnd)
                    && self.tracks.iter().find(|t| t.id == track).is_some_and(|t| {
                        t.track_automation.iter().any(|lane| {
                            lane.kind
                                == match parameter {
                                    RtTrackParameter::GainDb => CompiledTrackParamKind::Fader,
                                    RtTrackParameter::Pan => CompiledTrackParamKind::Pan,
                                }
                        })
                    })
            }
            RtEvent::SetPluginParam {
                instance,
                parameter,
                value,
                write,
            } => {
                matches!(write, AutomationWrite::Touch | AutomationWrite::TouchEnd)
                    && value.is_finite()
                    && self.tracks.iter().any(|track| {
                        track
                            .processors
                            .iter()
                            .enumerate()
                            .any(|(index, processor)| {
                                processor.instance_id == instance
                                    && track.automation.iter().any(|lane| {
                                        lane.processor == index
                                            && processor
                                                .music_rt_parameter_domain_matches(parameter)
                                            && (parameter.builtin_id()
                                                == Some(lane.parameter.as_str())
                                                || lane.matches_rt_parameter(parameter)
                                                || processor.matches_hosted_automation_parameter(
                                                    parameter,
                                                    &lane.parameter,
                                                ))
                                            && processor.music_parameter_value_is_safe(
                                                &lane.parameter,
                                                value,
                                            )
                                    })
                            })
                    })
            }
            _ => false,
        }
    }

    fn apply_event(&self, event: BlockEvent) {
        match event.event {
            RtEvent::SetParam {
                track,
                parameter,
                value,
                write,
            } => {
                if self.semantic_bundle.is_some() && !self.accepts_music_automation_event(event) {
                    self.static_rebuild_required_events
                        .fetch_add(1, Ordering::AcqRel);
                    return;
                }
                if let Some(track) = self.tracks.iter().find(|candidate| candidate.id == track) {
                    let kind = match parameter {
                        RtTrackParameter::GainDb => CompiledTrackParamKind::Fader,
                        RtTrackParameter::Pan => CompiledTrackParamKind::Pan,
                    };
                    if let Some(write) = write
                        && let Some(lane) =
                            track.track_automation.iter().find(|lane| lane.kind == kind)
                    {
                        lane.values.apply_write(write, value);
                        return;
                    }
                    if matches!(
                        write,
                        Some(
                            AutomationWrite::TouchEnd
                                | AutomationWrite::Resume
                                | AutomationWrite::LatchEnd
                        )
                    ) {
                        return;
                    }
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
            RtEvent::SetPluginParam {
                instance,
                parameter,
                value,
                write,
            } => {
                if self.semantic_bundle.is_some() && !self.accepts_music_automation_event(event) {
                    self.static_rebuild_required_events
                        .fetch_add(1, Ordering::AcqRel);
                    return;
                }
                for track in &self.tracks {
                    let Some(processor) = track
                        .processors
                        .iter()
                        .position(|candidate| candidate.instance_id == instance)
                    else {
                        continue;
                    };
                    let Some(parameter_name) = parameter.builtin_id() else {
                        if write != AutomationWrite::Commit
                            && let Some(lane) = track.automation.iter().find(|lane| {
                                lane.processor == processor
                                    && (lane.matches_rt_parameter(parameter)
                                        || track.processors[processor]
                                            .matches_hosted_automation_parameter(
                                                parameter,
                                                &lane.parameter,
                                            ))
                            })
                        {
                            lane.apply_write(write, value);
                            return;
                        }
                        track.processors[processor].set_parameter_event_rt(
                            track.hosted_chain.as_deref(),
                            parameter,
                            value,
                            event.sample_offset,
                        );
                        return;
                    };
                    let requires_output_transition = track.processors[processor]
                        .parameter_requires_output_transition(parameter_name);
                    let affects_latency =
                        track.processors[processor].parameter_affects_latency(parameter_name);
                    if write != AutomationWrite::Commit
                        && let Some(lane) = track.automation.iter().find(|lane| {
                            lane.processor == processor && lane.parameter == parameter_name
                        })
                    {
                        lane.apply_write(write, value);
                    } else {
                        track.processors[processor].set_parameter_rt(
                            track.hosted_chain.as_deref(),
                            parameter_name,
                            value,
                            event.sample_offset,
                        );
                    }
                    if affects_latency {
                        self.resolve_pdc();
                    }
                    if requires_output_transition {
                        self.parameter_revision.fetch_add(1, Ordering::AcqRel);
                    }
                    return;
                }
            }
            RtEvent::InstrumentNote {
                instance,
                note,
                velocity,
            } => {
                if !self.dispatch_instrument_note(instance, note, velocity) && velocity == 0 {
                    self.request_instance_live_midi_reset(instance);
                }
            }
            RtEvent::NoteOn {
                track,
                key,
                velocity,
            } => {
                self.apply_live_note(
                    track,
                    0,
                    key.min(127),
                    velocity.min(127),
                    event.sample_offset,
                );
            }
            RtEvent::NoteOff { track, key } => {
                self.apply_live_note(track, 0, key.min(127), 0, event.sample_offset);
            }
            RtEvent::MidiChannelMessage {
                track,
                status,
                data1,
                data2,
            } => {
                let channel = status & 0x0f;
                let key = data1.min(127);
                let value = data2.min(127);
                match status & 0xf0 {
                    0x90 => self.apply_live_note(track, channel, key, value, event.sample_offset),
                    0x80 => self.apply_live_note(track, channel, key, 0, event.sample_offset),
                    0xb0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::ControlChange {
                            controller: key,
                            value,
                        },
                        event.sample_offset,
                    ),
                    0xc0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::ProgramChange { program: key },
                        event.sample_offset,
                    ),
                    0xd0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::ChannelPressure { value: key },
                        event.sample_offset,
                    ),
                    0xe0 => self.apply_midi_event_on_channel(
                        track,
                        channel,
                        MidiEventKind::PitchBend {
                            value: u16::from(key) | (u16::from(value) << 7),
                        },
                        event.sample_offset,
                    ),
                    _ => {}
                }
            }
            RtEvent::PitchBend { track, value } => self.apply_midi_event(
                track,
                MidiEventKind::PitchBend {
                    value: value.min(16_383),
                },
                event.sample_offset,
            ),
            RtEvent::ControlChange {
                track,
                controller,
                value,
            } => self.apply_midi_event(
                track,
                MidiEventKind::ControlChange {
                    controller: controller.min(127),
                    value: value.min(127),
                },
                event.sample_offset,
            ),
            RtEvent::ChannelPressure { track, value } => self.apply_midi_event(
                track,
                MidiEventKind::ChannelPressure {
                    value: value.min(127),
                },
                event.sample_offset,
            ),
        }
    }

    // Some(false): caller retains ownership. Some(true): accepted exactly once,
    // or permanently invalid and explicitly settled with target-local uncertainty.
    // None preserves the ordinary built-in/automation-lane apply path.
    fn try_stage_external_parameter_event(&self, event: BlockEvent) -> Option<bool> {
        use crate::event::RtPluginParameter;
        use float_clap_host_adapter::RetainedParameterAdmissionError as E;
        if self.semantic_bundle.is_some() {
            return None;
        }
        let RtEvent::SetPluginParam {
            instance,
            parameter,
            value,
            write,
        } = event.event
        else {
            return None;
        };
        let (track, index) = self.tracks.iter().find_map(|track| {
            track
                .processors
                .iter()
                .position(|processor| processor.instance_id == instance)
                .map(|index| (track, index))
        })?;
        let processor = &track.processors[index];
        if write != AutomationWrite::Commit
            && track.automation.iter().any(|lane| {
                lane.processor == index
                    && (lane.matches_rt_parameter(parameter)
                        || processor
                            .matches_hosted_automation_parameter(parameter, &lane.parameter))
            })
        {
            return None;
        }
        match &processor.processor {
            CompiledProcessorKind::SandboxGain(chain) => {
                let parameter_id = match parameter {
                    RtPluginParameter::Vst3ParamId(id) | RtPluginParameter::AuParamId(id) => id,
                    _ => return None,
                };
                let point = SandboxParameterEvent {
                    sample_offset: event.sample_offset,
                    parameter_id,
                    value,
                };
                if !chain.parameter_event_is_valid(point) {
                    return None;
                }
                Some(processor.set_parameter_event_rt(None, parameter, value, event.sample_offset))
            }
            CompiledProcessorKind::Hosted { chain_index, kind } => {
                let chain = track.hosted_chain.as_ref()?;
                let parameter_id = match parameter {
                    RtPluginParameter::ClapParamId(id) => Some(id),
                    _ => parameter
                        .builtin_id()
                        .and_then(|name| kind.parameter_id(name)),
                };
                let Some(parameter_id) = parameter_id else {
                    chain.record_parameter_input_loss(*chain_index, None);
                    return Some(true);
                };
                match chain.try_push_parameter_event(
                    *chain_index,
                    RetainedParameterEvent {
                        sample_offset: event.sample_offset,
                        parameter_id,
                        value,
                    },
                ) {
                    Ok(()) => Some(true),
                    Err(E::Busy | E::Full | E::BlockNotReady) => Some(false),
                    Err(_) => {
                        // Invalid native ID/value/assembly is not an infinite HOL
                        // retry. Nor may an old vendor blob erase its committed edit.
                        chain.record_parameter_input_loss(*chain_index, Some(parameter_id));
                        Some(true)
                    }
                }
            }
            CompiledProcessorKind::BuiltIn(_) => None,
        }
    }

    fn apply_live_note(
        &self,
        track_id: TrackId,
        channel: u8,
        key: u8,
        velocity: u8,
        sample_offset: u32,
    ) {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return;
        };
        if track.live_midi_reset.load(Ordering::Acquire) != 0 {
            return;
        }
        if !track.initialize_live_pitch_bend_range(channel, sample_offset) {
            track.request_live_reset();
            return;
        }
        let count = &track.live_notes[usize::from(channel) * 128 + usize::from(key)];
        if velocity != 0 {
            count.store(
                count.load(Ordering::Relaxed).saturating_add(1),
                Ordering::Relaxed,
            );
            for &processor in &track.instrument_processors {
                if let CompiledProcessorKind::BuiltIn(instrument) =
                    &track.processors[processor].processor
                {
                    instrument.set_pitch_bend_range(track.pitch_bend_range);
                }
                track.processors[processor].note_on_scoped(key, velocity, channel, true);
            }
            for &processor in &track.external_midi_processors {
                // Live attacks are transient, not timeline notes to replay on resume.
                if track.processors[processor].control_only_bypass() {
                    continue;
                }
                let sent = track.processors[processor].note_on_external(
                    track.hosted_chain.as_deref(),
                    key,
                    velocity,
                    channel,
                    sample_offset,
                );
                if !sent {
                    track.request_live_reset();
                }
            }
        } else {
            count.store(
                count.load(Ordering::Relaxed).saturating_sub(1),
                Ordering::Relaxed,
            );
            for &processor in &track.instrument_processors {
                track.processors[processor].note_off_scoped(key, channel, true);
            }
            for &processor in &track.external_midi_processors {
                let sent = track.processors[processor].note_off_external(
                    track.hosted_chain.as_deref(),
                    key,
                    channel,
                    sample_offset,
                );
                if !sent {
                    track.request_live_reset();
                }
            }
        }
    }

    fn apply_midi_event(&self, track_id: TrackId, kind: MidiEventKind, sample_offset: u32) {
        self.apply_midi_event_on_channel(track_id, 0, kind, sample_offset);
    }

    fn apply_midi_event_on_channel(
        &self,
        track_id: TrackId,
        channel: u8,
        kind: MidiEventKind,
        sample_offset: u32,
    ) {
        let Some(track) = self.tracks.iter().find(|track| track.id == track_id) else {
            return;
        };
        if track.live_midi_reset.load(Ordering::Acquire) != 0 {
            return;
        }
        if !track.initialize_live_pitch_bend_range(channel, sample_offset) {
            track.request_live_reset();
            return;
        }
        for &processor in &track.instrument_processors {
            if let CompiledProcessorKind::BuiltIn(instrument) =
                &track.processors[processor].processor
            {
                instrument.set_pitch_bend_range(track.pitch_bend_range);
            }
            track.processors[processor].midi_event_scoped(kind, channel, true);
        }
        for &processor in &track.external_midi_processors {
            let sent = track.processors[processor].midi_event_external(
                track.hosted_chain.as_deref(),
                kind,
                channel,
                sample_offset,
            );
            if !sent {
                track.request_live_reset();
            }
        }
    }

    fn tempo_at_sample(&self, timeline_sample: i64) -> f64 {
        let segments = self.tempo_map.segments();
        let index = segments
            .partition_point(|segment| segment.start_sample().get() <= timeline_sample)
            .saturating_sub(1);
        segments[index].bpm()
    }

    fn beat_at_sample(&self, timeline_sample: i64) -> f64 {
        if timeline_sample >= 0 {
            return self
                .tempo_map
                .sample_to_beat(SampleTime::new(timeline_sample).unwrap_or(SampleTime::ZERO))
                .get() as f64
                / TICKS_PER_QUARTER as f64;
        }
        let initial_tempo = self.tempo_map.segments()[0].bpm();
        timeline_sample as f64 * initial_tempo / (f64::from(self.sample_rate) * 60.0)
    }

    fn process_track_input_frame(
        &self,
        track: &CompiledTrack,
        timeline_sample: i64,
        render_frame: u64,
        left: &mut f32,
        right: &mut f32,
    ) {
        let input_lag = track.input_lag.load(Ordering::Acquire);
        for (index, processor) in track.processors.iter().enumerate() {
            let lag = input_lag.saturating_add(chain_prefix_latency(track, index));
            let content_sample =
                self.transport_map
                    .lookup(render_frame, lag)
                    .unwrap_or_else(|| {
                        crate::transport_map::TransportMap::signed_projection(timeline_sample, lag)
                    });
            for lane in track
                .automation
                .iter()
                .filter(|lane| lane.processor == index)
            {
                if let Some(value) = lane.rendered_value(content_sample.max(0) as u64) {
                    processor.set_parameter_rt(
                        track.hosted_chain.as_deref(),
                        &lane.parameter,
                        value,
                        0,
                    );
                }
            }
            if processor.is_bypassed() && processor.bypass_delay.is_none() {
                continue;
            }
            processor.set_tempo(self.tempo_at_sample(content_sample));
            processor.process_frame(left, right);
        }
    }

    fn transport_info(
        &self,
        timeline_start: u64,
        transport: TransportRenderContext,
    ) -> SandboxTransportInfo {
        let TransportRenderContext {
            playing,
            recording,
            loop_enabled,
            loop_start,
            loop_end,
            timeline_epoch,
            ..
        } = transport;
        let sample = i64::try_from(timeline_start).unwrap_or(i64::MAX);
        let beat = self
            .tempo_map
            .sample_to_beat(SampleTime::new(sample).unwrap_or(SampleTime::ZERO));
        let (signature, bar_start_ticks) = meter_position(&self.meter_map, beat);
        let mut flags = TRANSPORT_FLAG_VALID;
        if playing {
            flags |= TRANSPORT_FLAG_PLAYING;
        }
        if recording {
            flags |= TRANSPORT_FLAG_RECORDING;
        }
        if loop_enabled && loop_start < loop_end {
            flags |= TRANSPORT_FLAG_CYCLING;
        }
        let loop_beat = |sample: u64| {
            let sample = SampleTime::new(i64::try_from(sample).unwrap_or(i64::MAX))
                .unwrap_or(SampleTime::ZERO);
            self.tempo_map.sample_to_beat(sample).get() as f64 / TICKS_PER_QUARTER as f64
        };
        SandboxTransportInfo {
            sample_rate: f64::from(self.sample_rate),
            tempo: self.tempo_at_sample(sample),
            project_time_samples: sample,
            project_time_music: beat.get() as f64 / TICKS_PER_QUARTER as f64,
            bar_position_music: bar_start_ticks as f64 / TICKS_PER_QUARTER as f64,
            time_sig_numerator: i32::from(signature.numerator()),
            time_sig_denominator: i32::from(signature.denominator()),
            flags,
            _reserved: [0; 3],
            cycle_start_music: loop_beat(loop_start),
            cycle_end_music: loop_beat(loop_end),
            // Native workers reset DSP on a changed packet epoch. A Music
            // content wrap only releases/chases timeline-owned voices; it must
            // not retire in-flight audio or reset externally held notes/tails.
            // Seek/stop/restart retain their explicit discontinuity epoch.
            timeline_epoch: if self
                .semantic_bundle
                .as_ref()
                .is_some_and(|bundle| bundle.profile == CompileProfile::SemanticMusicMaking)
            {
                transport.transport_epoch
            } else {
                timeline_epoch
            },
        }
    }
}

fn meter_position(meter_map: &MeterMap, beat: BeatTick) -> (TimeSignature, i64) {
    let segments = meter_map.segments();
    let index = segments
        .partition_point(|segment| segment.start_beat() <= beat)
        .saturating_sub(1);
    let segment = &segments[index];
    let signature = segment.time_signature();
    let bar_ticks = TICKS_PER_QUARTER
        .saturating_mul(4)
        .checked_div(i64::from(signature.denominator()))
        .unwrap_or(0)
        .saturating_mul(i64::from(signature.numerator()));
    let anchor = segment.start_beat().get();
    let bar_start = if bar_ticks > 0 {
        anchor.saturating_add(
            beat.get()
                .saturating_sub(anchor)
                .div_euclid(bar_ticks)
                .saturating_mul(bar_ticks),
        )
    } else {
        anchor
    };
    (signature, bar_start)
}

fn mix_ramp_samples(sample_rate: u32) -> u32 {
    (sample_rate / 1_000 * MIX_RAMP_MILLISECONDS).max(1)
}

impl Drop for CompiledGraph {
    fn drop(&mut self) {
        let mut chains: HashMap<usize, (Arc<SandboxGainChain>, usize)> = HashMap::new();
        for track in &self.tracks {
            for processor in &track.processors {
                if let CompiledProcessorKind::SandboxGain(chain) = &processor.processor {
                    let key = Arc::as_ptr(chain) as usize;
                    let entry = chains.entry(key).or_insert_with(|| (Arc::clone(chain), 0));
                    entry.1 += 1;
                }
            }
            if let Some(staged) = &track.staged {
                for segment in &staged.segments {
                    if let StageSegment::Foreign(stage) = segment {
                        let key = Arc::as_ptr(&stage.chain) as usize;
                        let entry = chains
                            .entry(key)
                            .or_insert_with(|| (Arc::clone(&stage.chain), 0));
                        entry.1 += 1;
                    }
                }
            }
        }
        for (chain, internal_refs) in chains.into_values() {
            if Arc::strong_count(&chain) == internal_refs + 1 {
                // +1 is this temporary Drop-local Arc. Other graph generations
                // or the live RT graph keep the tenant alive until their own Drop.
                chain.shutdown_child();
            }
        }
        assert!(
            !self.drop_audit.swap(true, Ordering::AcqRel),
            "compiled graph dropped more than once"
        );
    }
}

/// A retained timeline instrument must not retrigger or release its held notes
/// merely because a post-instrument effect was bypassed. Live audition/reset
/// transitions retain their separate reset contracts.
fn retained_midi_clock_compatible(source: &CompiledTrack, target: &CompiledTrack) -> bool {
    source.kind == TrackKind::Midi && target.kind == TrackKind::Midi
        && source.has_external_instrument == target.has_external_instrument
        && !source.has_live_notes() && !target.has_live_notes()
        && source.live_midi_reset.load(Ordering::Acquire) == 0
        && !source.pending_builtin_midi_reset.load(Ordering::Acquire)
        && !source.pending_external_midi_reset.load(Ordering::Acquire)
        && source.pitch_bend_range == target.pitch_bend_range
        && source.input_lag.load(Ordering::Acquire) == target.input_lag.load(Ordering::Acquire)
        && source.instrument_processors == target.instrument_processors
        && (!source.instrument_processors.is_empty() || source.has_external_instrument)
        && source.external_midi_processors == target.external_midi_processors
        && source.external_midi_processors.iter().all(|&index| matches!(
            (&source.processors[index].processor, &target.processors[index].processor),
            (CompiledProcessorKind::SandboxGain(a), CompiledProcessorKind::SandboxGain(b)) if Arc::ptr_eq(a,b)))
        && source.instrument_processors.iter().all(|&index| matches!(
            (&source.processors[index].processor, &target.processors[index].processor),
            (CompiledProcessorKind::BuiltIn(a), CompiledProcessorKind::BuiltIn(b)) if Arc::ptr_eq(a,b)))
        && source.midi_notes.len() == target.midi_notes.len()
        && source.midi_notes.iter().zip(&target.midi_notes).all(|(a,b)|
            a.clip_id == b.clip_id && a.start_sample == b.start_sample && a.end_sample == b.end_sample
            && a.key == b.key && a.velocity == b.velocity && a.channel == b.channel
            && a.frequency_hz == b.frequency_hz && a.muted.load(Ordering::Acquire) == b.muted.load(Ordering::Acquire))
        && source.midi_events.len() == target.midi_events.len()
        && source.midi_events.iter().zip(&target.midi_events).all(|(a,b)|
            a.clip_id == b.clip_id && a.sample == b.sample && a.kind == b.kind && a.channel == b.channel
            && a.muted.load(Ordering::Acquire) == b.muted.load(Ordering::Acquire))
}

/// Whether a track has compatible processing and source program in both graphs.
///
/// Compares the live values each graph would use now: immutable source storage,
/// clip geometry and fades, the adopted built-in instances, automation, mix, and
/// PDC lags. Hosted EQ chains must be the same retained chain. Streaming cursors,
/// foreign chains, and MIDI are not covered.
fn pdc_history_track_program_compatible(
    source: &CompiledTrack,
    target: &CompiledTrack,
    ignore_bus_mix_automation: bool,
    allow_hosted: bool,
    ignore_own_output_mix: bool,
) -> bool {
    let same_hosted_chain = match (&source.hosted_chain, &target.hosted_chain) {
        (Some(source), Some(target)) => allow_hosted && Arc::ptr_eq(source, target),
        _ => false,
    };
    let hosted_compatible =
        (source.hosted_chain.is_none() && target.hosted_chain.is_none()) || same_hosted_chain;
    let load32 = |value: &AtomicU32| value.load(Ordering::Acquire);
    let load64 = |value: &AtomicU64| value.load(Ordering::Acquire);
    let flag = |value: &AtomicBool| value.load(Ordering::Acquire);
    source.id == target.id
        && source.kind == target.kind
        && matches!(source.kind, TrackKind::Audio | TrackKind::Bus)
        && source.sample_rate == target.sample_rate
        && source.staged.is_none()
        && target.staged.is_none()
        && hosted_compatible
        && source.route_tap.is_none()
        && target.route_tap.is_none()
        && source.midi_notes.is_empty()
        && target.midi_notes.is_empty()
        && source.midi_events.is_empty()
        && target.midi_events.is_empty()
        && load32(&source.input_lag) == load32(&target.input_lag)
        && load32(&source.chain_latency) == load32(&target.chain_latency)
        && load32(&source.compensated_delay) == load32(&target.compensated_delay)
        && load32(&source.mix_ramp_remaining) == 0
        && load32(&target.mix_ramp_remaining) == 0
        && ((ignore_own_output_mix && source.kind == TrackKind::Audio && same_hosted_chain)
            || (load64(&source.gain_db_bits) == load64(&target.gain_db_bits)
                && load64(&source.pan_bits) == load64(&target.pan_bits)))
        && flag(&source.mute) == flag(&target.mute)
        && flag(&source.audible_by_solo) == flag(&target.audible_by_solo)
        && flag(&source.send_by_solo) == flag(&target.send_by_solo)
        && source.clips.len() == target.clips.len()
        && source
            .clips
            .iter()
            .zip(&target.clips)
            .all(|(source, target)| pdc_history_clip_compatible(source, target))
        && source.processors.len() == target.processors.len()
        && source
            .processors
            .iter()
            .zip(&target.processors)
            .all(|(source, target)| {
                pdc_history_processor_compatible(source, target, same_hosted_chain)
            })
        && source.automation.len() == target.automation.len()
        && source
            .automation
            .iter()
            .zip(&target.automation)
            .all(|(source, target)| {
                source.processor == target.processor
                    && source.parameter == target.parameter
                    && pdc_history_values_compatible(&source.values, &target.values)
            })
        && source
            .track_automation
            .iter()
            .filter(|lane| {
                !(ignore_bus_mix_automation
                    && source.kind == TrackKind::Bus
                    && matches!(
                        lane.kind,
                        CompiledTrackParamKind::Fader | CompiledTrackParamKind::Pan
                    ))
            })
            .count()
            == target
                .track_automation
                .iter()
                .filter(|lane| {
                    !(ignore_bus_mix_automation
                        && target.kind == TrackKind::Bus
                        && matches!(
                            lane.kind,
                            CompiledTrackParamKind::Fader | CompiledTrackParamKind::Pan
                        ))
                })
                .count()
        && source
            .track_automation
            .iter()
            .filter(|lane| {
                !(ignore_bus_mix_automation
                    && source.kind == TrackKind::Bus
                    && matches!(
                        lane.kind,
                        CompiledTrackParamKind::Fader | CompiledTrackParamKind::Pan
                    ))
            })
            .zip(target.track_automation.iter().filter(|lane| {
                !(ignore_bus_mix_automation
                    && target.kind == TrackKind::Bus
                    && matches!(
                        lane.kind,
                        CompiledTrackParamKind::Fader | CompiledTrackParamKind::Pan
                    ))
            }))
            .all(|(source, target)| {
                source.kind == target.kind
                    && pdc_history_values_compatible(&source.values, &target.values)
            })
}

fn pdc_history_clip_compatible(source: &CompiledClip, target: &CompiledClip) -> bool {
    let fade = |source: Option<CompiledFade>, target: Option<CompiledFade>| match (source, target) {
        (None, None) => true,
        (Some(source), Some(target)) => {
            source.samples == target.samples && source.curve == target.curve
        }
        _ => false,
    };
    let precompiled = match (&source.precompiled, &target.precompiled) {
        (None, None) => true,
        (Some(source), Some(target)) => Arc::ptr_eq(source, target),
        _ => false,
    };
    source.id == target.id
        && source.timeline_start == target.timeline_start
        && source.timeline_len == target.timeline_len
        && source.source_start == target.source_start
        && source.source_len == target.source_len
        && source.channels == target.channels
        && source.looped == target.looped
        && source.loop_phase == target.loop_phase
        && source.musical_cycle.is_none()
        && target.musical_cycle.is_none()
        && source.buffer.is_resident()
        && source.buffer.shares_storage_with(&target.buffer)
        && source.buffer.sample_rate() == target.buffer.sample_rate()
        && source.buffer.channels() == target.buffer.channels()
        && source.cursor.is_none()
        && target.cursor.is_none()
        && precompiled
        && source.gain_bits.load(Ordering::Acquire) == target.gain_bits.load(Ordering::Acquire)
        && source.muted.load(Ordering::Acquire) == target.muted.load(Ordering::Acquire)
        && source.reversed.load(Ordering::Acquire) == target.reversed.load(Ordering::Acquire)
        && fade(source.fade_in, target.fade_in)
        && fade(source.fade_out, target.fade_out)
}

/// Processors match only when the candidate adopted the same live instance.
fn pdc_history_processor_compatible(
    source: &CompiledProcessor,
    target: &CompiledProcessor,
    same_hosted_chain: bool,
) -> bool {
    source.instance_id == target.instance_id
        && source.plugin_id == target.plugin_id
        && source.latency_samples() == target.latency_samples()
        // Music retains a continuously warmed dry clock with the same DSP. A
        // bypass edit changes future processing, not audio already in route PDC.
        && (source.is_bypassed() == target.is_bypassed()
            || (source.bypass_delay.is_some() && target.bypass_delay.is_some()))
        && (matches!(
            (&source.processor, &target.processor),
            (CompiledProcessorKind::BuiltIn(source), CompiledProcessorKind::BuiltIn(target))
                if Arc::ptr_eq(source, target)
        ) || (same_hosted_chain
            && matches!(
                (&source.processor, &target.processor),
                (
                    CompiledProcessorKind::Hosted {
                        chain_index: source,
                        kind: HostedProcessorKind::Eq,
                    },
                    CompiledProcessorKind::Hosted {
                        chain_index: target,
                        kind: HostedProcessorKind::Eq,
                    }
                ) if source == target
            )))
}

fn pdc_history_values_compatible(
    source: &CompiledAutomationValues,
    target: &CompiledAutomationValues,
) -> bool {
    let write_state = source.write_state.load(Ordering::Acquire);
    source.points == target.points
        && write_state == target.write_state.load(Ordering::Acquire)
        && (write_state == 0
            || source.manual_value.load(Ordering::Acquire)
                == target.manual_value.load(Ordering::Acquire))
}

struct CompiledTrack {
    /// Block-staged chain for tracks hosting sandboxed plug-ins.
    staged: Option<StagedChain>,
    /// Timeline lag of the signal entering this track's chain, for route PDC.
    input_lag: AtomicU32,
    native_automation_epoch: AtomicU64,
    /// Delay applied only to this track's direct mix output; sends use edge delays.
    main_output_delay: crate::bus_stage::RouteDelay,
    /// Early taps and output alignment for a track that feeds plug-in bus routes.
    route_tap: Option<RouteTap>,
    id: TrackId,
    kind: TrackKind,
    pitch_bend_range: u8,
    pending_pitch_bend_range: AtomicBool,
    live_pitch_bend_channels: AtomicU16,
    skip_stem_source: bool,
    group_bus: Option<TrackId>,
    clips: Vec<CompiledClip>,
    midi_notes: Vec<CompiledMidiNote>,
    midi_note_off_indices: Vec<usize>,
    midi_events: Vec<CompiledMidiEvent>,
    sample_rate: u32,
    processors: Vec<CompiledProcessor>,
    instrument_processors: Vec<usize>,
    /// Counts live key presses by channel; updated by the single RT event consumer.
    live_notes: Arc<[AtomicU16]>,
    /// 0 normal, 1 reset requested, 2 reset complete until this chunk drains old events.
    live_midi_reset: AtomicU8,
    live_builtin_reset_done: AtomicBool,
    pending_builtin_midi_reset: AtomicBool,
    live_reset_controls: Box<[AtomicU8]>,
    offline_rendering: bool,
    external_midi_processors: Vec<usize>,
    /// Per-processor timeline note/sustain ledger. Retained foreign processors
    /// share this bounded atomic state across graph generations so a later Stop
    /// can release notes accepted before a structural graph replacement.
    timeline_midi_ledgers: Vec<Option<Arc<TimelineMidiLedger>>>,
    /// Lets resume chase timeline notes without resetting stopped audition voices.
    resume_after_stop: AtomicBool,
    /// Keeps timeline MIDI gated while a discontinuity's bounded release queue
    /// is full. Cleared once all retained processor ledgers have been released.
    pending_external_midi_reset: AtomicBool,
    has_external_instrument: bool,
    // Explicit Music empty-MIDI semantics: retain events, never synthesize a fallback tone.
    silent_event_only: bool,
    automation: Vec<CompiledAutomation>,
    track_automation: Vec<CompiledTrackParam>,
    hosted_chain: Option<Arc<RetainedClapChain>>,
    /// Prepared input must not be visible to routes before processed output is published.
    hosted_input_scratch: Vec<AtomicStereoSample>,
    chain_latency: std::sync::atomic::AtomicU32,
    compensated_delay: std::sync::atomic::AtomicU32,
    gain_db_bits: AtomicU64,
    pan_bits: AtomicU64,
    current_gain_db_bits: AtomicU64,
    current_pan_bits: AtomicU64,
    mix_ramp_remaining: AtomicU32,
    peak_left_bits: std::sync::atomic::AtomicU32,
    peak_right_bits: std::sync::atomic::AtomicU32,
    mute: AtomicBool,
    /// マスターまたはグループバスへの直接出力がSoloを通るか（Muteは別に判定）。
    audible_by_solo: AtomicBool,
    /// フェーダー後のセンド・取り出し経路がSoloを通るか。リターンSoloでは直接出力が止まっても生きる。
    send_by_solo: AtomicBool,
    last_midi_sample: AtomicI64,
    external_event_cursor: SampleEventCursor,
    external_note_on_cursor: SampleEventCursor,
    external_note_off_cursor: SampleEventCursor,
    nonfinite_samples_before_sanitization: AtomicU64,
}

// Catalog entries are scalar RT setters, not sample/media or lifecycle commands.
// Limiter lookahead is the one catalog setter which changes reported latency;
// reject it before candidate publication, including in otherwise-safe batches.
fn music_fixed_parameter_bounds(
    plugin: &float_core::PluginId,
    parameter: &str,
) -> Option<(f64, f64)> {
    music_fixed_bounds(plugin.backend, &plugin.id, parameter)
}

fn music_fixed_bounds(
    backend: float_core::PluginBackendKind,
    plugin: &str,
    parameter: &str,
) -> Option<(f64, f64)> {
    use float_core::PluginBackendKind;
    match backend {
        PluginBackendKind::BuiltIn
            if music_builtin_automation_parameter_is_safe(plugin, parameter) =>
        {
            float_core::builtin_effect_parameters(plugin)?
                .iter()
                .find(|p| p.id == parameter)
                .map(|p| (p.min, p.max))
        }
        PluginBackendKind::Clap => {
            let catalog = match HostedProcessorKind::from_plugin_id(plugin)? {
                HostedProcessorKind::Eq => float_dsp::EQ_PARAMETERS,
                HostedProcessorKind::Compressor => float_dsp::COMPRESSOR_PARAMETERS,
            };
            catalog
                .iter()
                .find(|p| p.id == parameter)
                .map(|p| (p.min, p.max))
        }
        _ => None,
    }
}

/// Whether the shared compiler never hosts this CLAP descriptor.
///
/// Only an enabled built-in self-CLAP kind on a track whose enabled chain is
/// entirely such kinds forms a retained chain. Every other CLAP descriptor is
/// skipped (bypassed) or degraded with a compile warning, leaving an exact
/// passthrough; this is the Legacy behaviour Music preserves.
fn legacy_clap_effect_degrades(
    track: &float_core::Track,
    effect: &float_core::EffectInstance,
) -> bool {
    effect.plugin_id().backend == float_core::PluginBackendKind::Clap
        && (!effect.enabled()
            || HostedProcessorKind::from_plugin_id(&effect.plugin_id().id).is_none()
            || !track
                .chain()
                .iter()
                .filter(|candidate| candidate.enabled())
                .all(|candidate| {
                    candidate.plugin_id().backend == float_core::PluginBackendKind::Clap
                        && HostedProcessorKind::from_plugin_id(&candidate.plugin_id().id).is_some()
                }))
}

fn music_plugin_lane_targets_degraded_clap(
    track: &float_core::Track,
    target: &AutomationTarget,
) -> bool {
    let AutomationTarget::Plugin {
        instance_id,
        plugin_id,
        ..
    } = target
    else {
        return false;
    };
    plugin_id.backend == float_core::PluginBackendKind::Clap
        && track.chain().iter().any(|effect| {
            effect.id() == *instance_id
                && effect.plugin_id() == plugin_id
                && legacy_clap_effect_degrades(track, effect)
        })
}

fn music_builtin_automation_parameter_is_safe(plugin: &str, parameter: &str) -> bool {
    !matches!((plugin, parameter), ("float.limiter", "lookahead_ms"))
        && float_core::builtin_effect_parameters(plugin)
            .is_some_and(|catalog| catalog.iter().any(|p| p.id == parameter))
        && crate::RtPluginParameter::from_builtin_id(parameter).is_some()
}

impl CompiledTrack {
    fn processor_content_sample(&self, timeline_sample: i64, processor: usize) -> i64 {
        let prefix_latency = self.processors[..processor.min(self.processors.len())]
            .iter()
            .filter(|processor| !processor.is_bypassed() || processor.bypass_delay.is_some())
            .map(CompiledProcessor::latency_samples)
            .sum::<u32>();
        timeline_sample.saturating_sub(i64::from(prefix_latency))
    }

    fn record_timeline_note(&self, processor: usize, channel: u8, key: u8, note_on: bool) {
        let Some(ledger) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
        else {
            return;
        };
        let counter =
            &ledger.note_counts[usize::from(channel.min(15)) * 128 + usize::from(key.min(127))];
        let mut count = counter.load(Ordering::Relaxed);
        loop {
            let next = if note_on {
                count.saturating_add(1)
            } else {
                let Some(next) = count.checked_sub(1) else {
                    return;
                };
                next
            };
            match counter.compare_exchange_weak(count, next, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(observed) => count = observed,
            }
        }
    }

    fn record_timeline_sustain(&self, processor: usize, channel: u8, down: bool) {
        let Some(sustain) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
            .map(|ledger| &ledger.sustain)
        else {
            return;
        };
        let bit = 1_u16 << channel.min(15);
        if down {
            sustain.fetch_or(bit, Ordering::Relaxed);
        } else {
            sustain.fetch_and(!bit, Ordering::Relaxed);
        }
    }

    fn record_timeline_controller(&self, processor: usize, channel: u8, kind: MidiEventKind) {
        if self.offline_rendering
            && let Some(ledger) = &self.timeline_midi_ledgers[processor]
        {
            let bit = selection_bit(channel, kind);
            if bit != 0 {
                ledger.selection.fetch_or(bit, Ordering::Relaxed);
            }
        }
        match kind {
            MidiEventKind::ControlChange {
                controller: 64,
                value,
            } => self.record_timeline_sustain(processor, channel, value >= 64),
            MidiEventKind::ControlChange {
                controller: 123, ..
            } => self.clear_timeline_channel_notes(processor, channel),
            _ => {}
        }
    }

    fn clear_timeline_channel_notes(&self, processor: usize, channel: u8) {
        let Some(ledger) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
        else {
            return;
        };
        let first = usize::from(channel.min(15)) * 128;
        for count in &ledger.note_counts[first..first + 128] {
            count.store(0, Ordering::Relaxed);
        }
    }

    fn clear_timeline_notes(&self, processor: usize) {
        if let Some(ledger) = self
            .timeline_midi_ledgers
            .get(processor)
            .and_then(Option::as_ref)
        {
            for count in ledger.note_counts.iter() {
                count.store(0, Ordering::Relaxed);
            }
        }
    }

    /// Sends pending timeline-owned note and sustain releases without affecting
    /// stopped audition notes. Failed sends remain tracked for the next block.
    fn release_timeline_voices(&self, sample_offset: u32) -> bool {
        self.release_timeline_voices_for(sample_offset, 0..self.timeline_midi_ledgers.len())
    }

    fn release_timeline_voices_for(
        &self,
        sample_offset: u32,
        processor_indices: impl Iterator<Item = usize>,
    ) -> bool {
        let mut pending = false;
        for processor_index in processor_indices {
            let Some(ledger) = self.timeline_midi_ledgers[processor_index].as_ref() else {
                continue;
            };
            let processor = &self.processors[processor_index];
            let mut budget = STOP_RELEASE_EVENT_BUDGET;
            let mut send_failed = false;

            let sustained = ledger.sustain.load(Ordering::Relaxed);
            for channel in 0..16_u8 {
                let bit = 1_u16 << channel;
                if sustained & bit == 0 {
                    continue;
                }
                if budget == 0 {
                    pending = true;
                    break;
                }
                let sent = match &processor.processor {
                    CompiledProcessorKind::BuiltIn(_) => {
                        processor.midi_event_scoped(
                            MidiEventKind::ControlChange {
                                controller: 64,
                                value: 0,
                            },
                            channel,
                            false,
                        );
                        true
                    }
                    _ => processor.midi_event_external(
                        self.hosted_chain.as_deref(),
                        MidiEventKind::ControlChange {
                            controller: 64,
                            value: 0,
                        },
                        channel,
                        sample_offset,
                    ),
                };
                if sent {
                    ledger.sustain.fetch_and(!bit, Ordering::Relaxed);
                    budget -= 1;
                } else {
                    pending = true;
                    send_failed = true;
                    break;
                }
            }

            if send_failed || budget == 0 {
                pending = true;
                continue;
            }
            'notes: for channel in 0..16_u8 {
                for key in 0..128_u8 {
                    let count = &ledger.note_counts[usize::from(channel) * 128 + usize::from(key)];
                    while count.load(Ordering::Relaxed) != 0 {
                        if budget == 0 {
                            pending = true;
                            break;
                        }
                        let sent = match &processor.processor {
                            CompiledProcessorKind::BuiltIn(_) => {
                                processor.note_off_scoped(key, channel, false);
                                true
                            }
                            _ => processor.note_off_external(
                                self.hosted_chain.as_deref(),
                                key,
                                channel,
                                sample_offset,
                            ),
                        };
                        if sent {
                            self.record_timeline_note(processor_index, channel, key, false);
                            budget -= 1;
                        } else {
                            pending = true;
                            break 'notes;
                        }
                    }
                    if budget == 0 {
                        break;
                    }
                }
                if budget == 0 {
                    break;
                }
            }
            if ledger
                .note_counts
                .iter()
                .any(|count| count.load(Ordering::Relaxed) != 0)
                || ledger.sustain.load(Ordering::Relaxed) != 0
            {
                pending = true;
            }
        }
        pending
    }

    fn has_live_notes(&self) -> bool {
        self.instrument_processors
            .iter()
            .any(|&processor| self.processors[processor].has_live_notes())
    }

    fn request_live_reset(&self) {
        if self.live_midi_reset.load(Ordering::Acquire) == 0 {
            self.live_builtin_reset_done.store(false, Ordering::Relaxed);
            for progress in &self.live_reset_controls {
                progress.store(0, Ordering::Relaxed);
            }
            self.live_midi_reset.store(1, Ordering::Release);
        }
    }

    fn reset_live_midi(&self, sample_offset: u32) -> bool {
        if !self.live_builtin_reset_done.swap(true, Ordering::AcqRel) {
            for &processor in &self.instrument_processors {
                self.processors[processor].reset_instrument();
                self.clear_timeline_notes(processor);
                if let Some(ledger) = &self.timeline_midi_ledgers[processor] {
                    ledger.sustain.store(0, Ordering::Relaxed);
                }
            }
            // Built-in panic resets all voices. Force a same-block timeline
            // chase so continuous playback immediately restores committed notes.
            self.last_midi_sample.store(i64::MIN, Ordering::Release);
        }
        let mut budget = STOP_RELEASE_EVENT_BUDGET;
        for (index, &processor) in self.external_midi_processors.iter().enumerate() {
            let progress = &self.live_reset_controls[index];
            while progress.load(Ordering::Relaxed) < 32 {
                let next = progress.load(Ordering::Relaxed);
                let channel = next / 2;
                let controller = if next.is_multiple_of(2) { 64 } else { 123 };
                if budget == 0
                    || !self.processors[processor].midi_event_external(
                        self.hosted_chain.as_deref(),
                        MidiEventKind::ControlChange {
                            controller,
                            value: 0,
                        },
                        channel,
                        sample_offset,
                    )
                {
                    return false;
                }
                budget -= 1;
                progress.store(next + 1, Ordering::Relaxed);
            }
        }
        for channel in 0..16_u8 {
            for key in 0..128_u8 {
                let count = &self.live_notes[usize::from(channel) * 128 + usize::from(key)];
                while count.load(Ordering::Relaxed) != 0 {
                    for &processor in &self.external_midi_processors {
                        if budget == 0
                            || !self.processors[processor].note_off_external(
                                self.hosted_chain.as_deref(),
                                key,
                                channel,
                                sample_offset,
                            )
                        {
                            return false;
                        }
                        budget -= 1;
                    }
                    // No external sends still needs a bounded operation count.
                    if self.external_midi_processors.is_empty() {
                        if budget == 0 {
                            return false;
                        }
                        budget -= 1;
                    }
                    count.store(count.load(Ordering::Relaxed) - 1, Ordering::Relaxed);
                }
            }
        }
        true
    }

    fn note_ons_at(&self, sample: i64) -> &[CompiledMidiNote] {
        let range = equal_sample_range_by(&self.midi_notes, sample, |note| note.start_sample);
        &self.midi_notes[range]
    }

    fn note_off_indices_at(&self, sample: i64) -> &[usize] {
        let range = equal_sample_range_by(&self.midi_note_off_indices, sample, |&index| {
            self.midi_notes[index].end_sample
        });
        &self.midi_note_off_indices[range]
    }

    fn midi_events_at(&self, sample: i64) -> &[CompiledMidiEvent] {
        let range = equal_sample_range_by(&self.midi_events, sample, |event| event.sample);
        &self.midi_events[range]
    }

    fn render_sample_pre_fader(
        &self,
        time: SourceRenderTime,
        tempo: f64,
        note_chase_enabled: bool,
        mode: SourceRenderMode,
        left: &mut f32,
        right: &mut f32,
    ) {
        self.render_source_sample_pre_fader(time, note_chase_enabled, mode, left, right);
        let SourceRenderTime {
            timeline_sample, ..
        } = time;
        for lane in &self.automation {
            if let Some(value) = lane.rendered_value(
                self.processor_content_sample(timeline_sample, lane.processor)
                    .max(0) as u64,
            ) {
                self.processors[lane.processor].set_parameter_rt(
                    self.hosted_chain.as_deref(),
                    &lane.parameter,
                    value,
                    0,
                );
            }
        }
        for processor in &self.processors {
            if processor.is_bypassed() && processor.bypass_delay.is_none() {
                continue;
            }
            processor.set_tempo(tempo);
            processor.process_frame(left, right);
        }
    }

    fn render_source_sample_pre_fader(
        &self,
        time: SourceRenderTime,
        note_chase_enabled: bool,
        mode: SourceRenderMode,
        left: &mut f32,
        right: &mut f32,
    ) {
        let source_sample = time.source_sample;
        if mode.idle {
            self.initialize_pitch_bend_range(0);
        }
        let mut track_left = 0.0;
        let mut track_right = 0.0;
        if !mode.idle {
            for clip in &self.clips {
                clip.render_sample(
                    source_sample,
                    mode.offline,
                    &mut track_left,
                    &mut track_right,
                );
            }
            if !self.instrument_processors.is_empty() {
                let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
                self.dispatch_builtin_midi(
                    source_sample,
                    note_chase_enabled,
                    previous.checked_add(1) != Some(source_sample),
                );
            } else if !self.silent_event_only {
                for note in &self.midi_notes {
                    note.render_sample(
                        source_sample,
                        self.sample_rate,
                        &mut track_left,
                        &mut track_right,
                    );
                }
            }
        }
        *left += track_left;
        *right += track_right;
    }

    /// Sends timeline MIDI at `source_sample` to built-in instruments.
    fn dispatch_builtin_midi(
        &self,
        source_sample: i64,
        note_chase_enabled: bool,
        discontinuous: bool,
    ) {
        let mut chase = discontinuous;
        if discontinuous && !self.resume_after_stop.load(Ordering::Acquire) && self.has_live_notes()
        {
            self.pending_builtin_midi_reset
                .store(true, Ordering::Release);
        }
        if self.pending_builtin_midi_reset.load(Ordering::Acquire) {
            let pending =
                self.release_timeline_voices_for(0, self.instrument_processors.iter().copied());
            self.pending_builtin_midi_reset
                .store(pending, Ordering::Release);
            if pending {
                return;
            }
            chase = true;
        }
        if chase {
            for &processor in &self.instrument_processors {
                if let CompiledProcessorKind::BuiltIn(instrument) =
                    &self.processors[processor].processor
                {
                    instrument.set_pitch_bend_range(self.pitch_bend_range);
                }
            }
            if !self.resume_after_stop.load(Ordering::Acquire) && !self.has_live_notes() {
                for &processor in &self.instrument_processors {
                    self.processors[processor].reset_instrument();
                    self.clear_timeline_notes(processor);
                    if let Some(ledger) = self.timeline_midi_ledgers[processor].as_ref() {
                        ledger.sustain.store(0, Ordering::Relaxed);
                    }
                }
            }
            self.for_each_controller_chase(source_sample, |channel, kind| {
                for &processor in &self.instrument_processors {
                    self.processors[processor].midi_event_scoped(kind, channel, false);
                    self.record_timeline_controller(processor, channel, kind);
                }
            });
            if note_chase_enabled {
                for note in &self.midi_notes {
                    if note.active_at(source_sample) {
                        for &processor in &self.instrument_processors {
                            self.processors[processor].note_on_scoped(
                                note.key,
                                note.velocity,
                                note.channel,
                                false,
                            );
                            self.record_timeline_note(processor, note.channel, note.key, true);
                        }
                    }
                }
            }
        }
        for event in self.midi_events_at(source_sample) {
            if event.event_at(source_sample) {
                for &processor in &self.instrument_processors {
                    self.processors[processor].midi_event_scoped(event.kind, event.channel, false);
                    self.record_timeline_controller(processor, event.channel, event.kind);
                }
            }
        }
        for &note_index in self.note_off_indices_at(source_sample) {
            let note = &self.midi_notes[note_index];
            for &processor in &self.instrument_processors {
                self.processors[processor].note_off_scoped(note.key, note.channel, false);
                self.record_timeline_note(processor, note.channel, note.key, false);
            }
        }
        for note in self.note_ons_at(source_sample) {
            if !note.muted.load(Ordering::Acquire) {
                for &processor in &self.instrument_processors {
                    self.processors[processor].note_on_scoped(
                        note.key,
                        note.velocity,
                        note.channel,
                        false,
                    );
                    self.record_timeline_note(processor, note.channel, note.key, true);
                }
            }
        }
    }

    /// Renders one source frame of a staged track into its plane.
    ///
    /// Sources, MIDI and the built-ins before the first sandbox run per sample,
    /// exactly like an unstaged track; the rest of the chain runs per block in
    /// [`CompiledGraph::run_stages`].
    fn render_staged_source_sample(
        &self,
        staged: &StagedChain,
        context: StagedSourceSampleContext<'_>,
    ) {
        let StagedSourceSampleContext {
            transport_map,
            time,
            frame_offset,
            frames,
            tempo,
            note_chase_enabled,
            mode,
        } = context;
        let SourceRenderTime {
            timeline_sample,
            source_sample,
            render_frame,
        } = time;
        // Mute and solo silence a track at the mix point, never at its chain
        // input, so the chain stays tied to the timeline (phase 0086).
        let mut left = 0.0;
        let mut right = 0.0;
        if frame_offset == 0
            && (mode.idle || self.last_midi_sample.load(Ordering::Acquire) != i64::MIN)
        {
            self.initialize_pitch_bend_range(0);
        }
        if !mode.idle {
            let discontinuous = if self.instrument_processors.is_empty()
                && self.external_midi_processors.is_empty()
            {
                false
            } else {
                let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
                previous.checked_add(1) != Some(source_sample)
            };
            self.queue_external_midi_events_at(
                source_sample,
                frame_offset,
                note_chase_enabled,
                discontinuous,
            );
            for clip in &self.clips {
                clip.render_sample(source_sample, mode.offline, &mut left, &mut right);
            }
            if !self.instrument_processors.is_empty() {
                self.dispatch_builtin_midi(source_sample, note_chase_enabled, discontinuous);
            } else if !self.has_external_instrument && !self.silent_event_only {
                for note in &self.midi_notes {
                    note.render_sample(source_sample, self.sample_rate, &mut left, &mut right);
                }
            }
        }
        self.apply_staged_prefix_automation(staged, transport_map, render_frame, timeline_sample);
        self.apply_staged_foreign_automation(
            self,
            transport_map,
            staged,
            render_frame,
            timeline_sample,
            frame_offset,
            frames,
        );
        for processor in &self.processors[..staged.first_foreign] {
            if processor.is_bypassed() && processor.bypass_delay.is_none() {
                continue;
            }
            processor.set_tempo(tempo);
            processor.process_frame(&mut left, &mut right);
        }
        crate::bus_stage::store(&staged.plane_left, frame_offset, left);
        crate::bus_stage::store(&staged.plane_right, frame_offset, right);
    }

    /// Queues automation for this frame to the sandboxes of a staged chain.
    ///
    /// Every lane emits a point on its compiled stride and on the final frame
    /// of the chunk, so all lanes of one instance fit its per-block event
    /// queue while the plug-in still reaches each interval's end value.
    #[allow(clippy::too_many_arguments)]
    fn apply_staged_foreign_automation(
        &self,
        track: &CompiledTrack,
        transport_map: &crate::transport_map::TransportMap,
        staged: &StagedChain,
        render_frame: u64,
        timeline_sample: i64,
        frame_offset: usize,
        frames: usize,
    ) {
        if frame_offset == 0 {
            for p in &self.processors[staged.first_foreign..] {
                if let CompiledProcessorKind::SandboxGain(chain) = &p.processor {
                    let epoch = self.native_automation_epoch.load(Ordering::Acquire);
                    if chain.is_clap_child() {
                        if chain.automation_epoch_is_ready(epoch) {
                            chain.drain_clap_parameters();
                        }
                    } else {
                        chain.drain_native_restores(epoch);
                    }
                }
            }
        }
        let interval_end = frame_offset.saturating_add(1) >= frames;
        for lane in self.automation.iter().filter(|lane| {
            lane.processor >= staged.first_foreign
                && (interval_end || frame_offset.is_multiple_of(lane.native_event_stride))
                && matches!(
                    self.processors[lane.processor].processor,
                    CompiledProcessorKind::SandboxGain(_)
                )
        }) {
            let CompiledProcessorKind::SandboxGain(chain) =
                &self.processors[lane.processor].processor
            else {
                continue;
            };
            if !chain
                .automation_epoch_is_ready(self.native_automation_epoch.load(Ordering::Acquire))
            {
                continue;
            }
            let lag = track
                .input_lag
                .load(Ordering::Acquire)
                .saturating_add(chain_prefix_latency(track, lane.processor));
            let content_sample = transport_map.lookup(render_frame, lag).unwrap_or_else(|| {
                crate::transport_map::TransportMap::signed_projection(timeline_sample, lag)
            });
            if let Some((value, origin)) = u64::try_from(content_sample)
                .ok()
                .and_then(|sample| lane.values.rendered_value_with_origin(sample))
                && let Some(parameter_id) = sandbox_parameter_id(&lane.parameter)
            {
                let event = SandboxParameterEvent {
                    sample_offset: frame_offset as u32,
                    parameter_id,
                    value,
                };
                match origin {
                    AutomationValueOrigin::Generated => {
                        if !self.processors[lane.processor].control_only_bypass() {
                            chain.push_automation_parameter_event(event);
                        }
                    }
                    AutomationValueOrigin::Manual => {
                        chain.push_parameter_event(event);
                    }
                }
            }
        }
    }

    /// Evaluates the lanes of the built-in prefix before a staged chain's first
    /// foreign processor at their retained content time.
    ///
    /// Like [`CompiledGraph::process_track_input_frame`], each lane follows the
    /// node's input lag plus the chain latency before it through the transport
    /// map, so latency-delayed input and loop wraps pick the lane position of
    /// the audio actually reaching the processor.
    fn apply_staged_prefix_automation(
        &self,
        staged: &StagedChain,
        transport_map: &crate::transport_map::TransportMap,
        render_frame: u64,
        timeline_sample: i64,
    ) {
        let input_lag = self.input_lag.load(Ordering::Acquire);
        for lane in self
            .automation
            .iter()
            .filter(|lane| lane.processor < staged.first_foreign)
        {
            let lag = input_lag.saturating_add(chain_prefix_latency(self, lane.processor));
            let content_sample = transport_map.lookup(render_frame, lag).unwrap_or_else(|| {
                crate::transport_map::TransportMap::signed_projection(timeline_sample, lag)
            });
            if let Some(value) = lane.rendered_value(content_sample.max(0) as u64) {
                self.processors[lane.processor].set_parameter_rt(None, &lane.parameter, value, 0);
            }
        }
    }

    /// Applies the built-in prefix before a staged chain's first foreign processor.
    #[allow(clippy::too_many_arguments)]
    fn process_staged_input_prefix(
        &self,
        staged: &StagedChain,
        transport_map: &crate::transport_map::TransportMap,
        render_frame: u64,
        timeline_sample: i64,
        tempo: f64,
        left: &mut f32,
        right: &mut f32,
    ) {
        self.apply_staged_prefix_automation(staged, transport_map, render_frame, timeline_sample);
        for processor in &self.processors[..staged.first_foreign] {
            if !processor.is_bypassed() || processor.bypass_delay.is_some() {
                processor.set_tempo(tempo);
                processor.process_frame(left, right);
            }
        }
    }

    fn apply_hosted_input_automation(
        &self,
        timeline_sample: i64,
        transport_map: &crate::transport_map::TransportMap,
        render_frame: u64,
        frame_offset: usize,
    ) {
        let Some(chain) = &self.hosted_chain else {
            return;
        };
        for lane in &self.automation {
            let lag = self
                .input_lag
                .load(Ordering::Acquire)
                .saturating_add(chain_prefix_latency(self, lane.processor));
            let content = transport_map.lookup(render_frame, lag).unwrap_or_else(|| {
                crate::transport_map::TransportMap::signed_projection(timeline_sample, lag)
            });
            if let Ok(content) = u64::try_from(content)
                && let Some(value) = lane.rendered_value(content)
            {
                self.processors[lane.processor].set_parameter_rt(
                    Some(chain),
                    &lane.parameter,
                    value,
                    frame_offset as u32,
                );
            }
        }
    }

    fn render_hosted_input_sample(
        &self,
        timeline_sample: i64,
        transport_map: &crate::transport_map::TransportMap,
        render_frame: u64,
        frame_offset: usize,
        note_chase_enabled: bool,
        mode: SourceRenderMode,
    ) -> (f32, f32) {
        let SourceRenderMode { idle, offline } = mode;
        let Some(chain) = &self.hosted_chain else {
            return (0.0, 0.0);
        };
        let mut left = 0.0;
        let mut right = 0.0;
        if frame_offset == 0 && (idle || self.last_midi_sample.load(Ordering::Acquire) != i64::MIN)
        {
            self.initialize_pitch_bend_range(0);
        }
        let source_sample = transport_map
            .lookup(render_frame, self.input_lag.load(Ordering::Acquire))
            .unwrap_or_else(|| {
                crate::transport_map::TransportMap::signed_projection(
                    timeline_sample,
                    self.input_lag.load(Ordering::Acquire),
                )
            });
        if !idle {
            self.queue_external_midi_events(source_sample, frame_offset, note_chase_enabled);
            for clip in &self.clips {
                clip.render_sample(source_sample, offline, &mut left, &mut right);
            }
            if !self.has_external_instrument && !self.silent_event_only {
                for note in &self.midi_notes {
                    note.render_sample(source_sample, self.sample_rate, &mut left, &mut right);
                }
            }
        }
        for lane in &self.automation {
            let lag = self
                .input_lag
                .load(Ordering::Acquire)
                .saturating_add(chain_prefix_latency(self, lane.processor));
            let content = transport_map.lookup(render_frame, lag).unwrap_or_else(|| {
                crate::transport_map::TransportMap::signed_projection(timeline_sample, lag)
            });
            if let Ok(content) = u64::try_from(content)
                && let Some(value) = lane.rendered_value(content)
            {
                self.processors[lane.processor].set_parameter_rt(
                    Some(chain),
                    &lane.parameter,
                    value,
                    frame_offset as u32,
                );
            }
        }
        (left, right)
    }

    fn queue_external_midi_events(
        &self,
        source_sample: i64,
        frame_offset: usize,
        note_chase_enabled: bool,
    ) {
        if self.external_midi_processors.is_empty() {
            return;
        }
        let previous = self.last_midi_sample.swap(source_sample, Ordering::AcqRel);
        self.queue_external_midi_events_at(
            source_sample,
            frame_offset,
            note_chase_enabled,
            previous.checked_add(1) != Some(source_sample),
        );
    }

    fn queue_external_midi_events_at(
        &self,
        source_sample: i64,
        frame_offset: usize,
        note_chase_enabled: bool,
        discontinuous: bool,
    ) {
        if self.external_midi_processors.is_empty() {
            return;
        }
        let sample_offset = frame_offset as u32;
        if discontinuous && !self.resume_after_stop.load(Ordering::Acquire) {
            // A graph may have been recompiled after a clip/key was removed.
            // Release the ledger carried by each retained processor instead
            // of reconstructing held notes from the new timeline.
            self.pending_external_midi_reset
                .store(true, Ordering::Release);
        }
        let mut chase_after_reset = discontinuous;
        if self.pending_external_midi_reset.load(Ordering::Acquire) {
            let pending = self.release_timeline_voices_for(
                sample_offset,
                self.external_midi_processors.iter().copied(),
            );
            self.pending_external_midi_reset
                .store(pending, Ordering::Release);
            if pending {
                return;
            }
            // The discontinuity's first sample may have been skipped while old
            // notes were pending. Chase the current sample once after release.
            chase_after_reset = true;
        }
        let send_controller = |processor: usize, channel, kind| {
            let p = &self.processors[processor];
            if p.waiting_for_epoch() && selection_bit(channel, kind) == 0 {
                return true; // Re-evaluate at resume; keep program selection on its original path.
            }
            let sent =
                p.midi_event_external(self.hosted_chain.as_deref(), kind, channel, sample_offset);
            if sent {
                self.record_timeline_controller(processor, channel, kind);
            }
            sent
        };
        // Latch once per block: an acknowledgement between two samples must
        // not let a normal attack through before the deferred chase.
        if !self.offline_rendering && (chase_after_reset || frame_offset == 0) {
            let epoch = self.native_automation_epoch.load(Ordering::Acquire);
            for &processor in &self.external_midi_processors {
                let p = &self.processors[processor];
                let (CompiledProcessorKind::SandboxGain(chain), Some(ledger)) =
                    (&p.processor, &p.timeline_midi_ledger)
                else {
                    continue;
                };
                let waiting = p.waiting_for_epoch();
                if chain.defer_instrument_midi(epoch, waiting) {
                    ledger.waiting_for_epoch.store(true, Ordering::Relaxed);
                } else if waiting {
                    ledger.waiting_for_epoch.store(false, Ordering::Relaxed);
                    ledger.chase_on_resume.store(true, Ordering::Release);
                    if !chase_after_reset {
                        self.for_each_controller_chase(source_sample, |channel, kind| {
                            if selection_bit(channel, kind) == 0 {
                                send_controller(processor, channel, kind);
                            }
                        });
                    }
                }
            }
        }
        if chase_after_reset {
            let mut chase_sent = true;
            self.for_each_controller_chase(source_sample, |channel, kind| {
                for &processor in &self.external_midi_processors {
                    chase_sent &= send_controller(processor, channel, kind);
                }
            });
            self.pending_pitch_bend_range
                .store(!chase_sent, Ordering::Release);
        }
        let events = self
            .external_event_cursor
            .range(&self.midi_events, source_sample, |event| event.sample);
        for event in &self.midi_events[events] {
            if event.event_at(source_sample) {
                for &processor in &self.external_midi_processors {
                    send_controller(processor, event.channel, event.kind);
                }
            }
        }
        let note_offs = self.external_note_off_cursor.range(
            &self.midi_note_off_indices,
            source_sample,
            |&index| self.midi_notes[index].end_sample,
        );
        for &note_index in &self.midi_note_off_indices[note_offs] {
            let note = &self.midi_notes[note_index];
            for &processor in &self.external_midi_processors {
                // Do not release a live voice for a timeline attack we skipped.
                if (self.processors[processor].control_only_bypass()
                    || (note_chase_enabled && self.processors[processor].waiting_for_epoch()))
                    && self.timeline_midi_ledgers[processor]
                        .as_ref()
                        .is_some_and(|ledger| !ledger.holds(note))
                {
                    continue;
                }
                let sent = self.processors[processor].note_off_external(
                    self.hosted_chain.as_deref(),
                    note.key,
                    note.channel,
                    sample_offset,
                );
                if sent {
                    self.record_timeline_note(processor, note.channel, note.key, false);
                }
            }
        }
        // Release before counting held voices: an off at this sample must not
        // cancel a replacement attack on the same channel and key.
        if chase_after_reset || frame_offset == 0 {
            for &processor in &self.external_midi_processors {
                let p = &self.processors[processor];
                if p.waiting_for_epoch() {
                    continue;
                }
                let resumed = p.timeline_midi_ledger.as_ref().is_some_and(|ledger| {
                    ledger.chase_on_resume.load(Ordering::Acquire)
                        && !p.is_bypassed()
                        && ledger.chase_on_resume.swap(false, Ordering::AcqRel)
                });
                if !note_chase_enabled || !(chase_after_reset || resumed) || p.control_only_bypass()
                {
                    continue;
                }
                self.chase_external_notes(
                    processor,
                    source_sample,
                    sample_offset,
                    resumed && !chase_after_reset,
                );
            }
        }
        let note_ons =
            self.external_note_on_cursor
                .range(&self.midi_notes, source_sample, |note| note.start_sample);
        for note in &self.midi_notes[note_ons] {
            if !note.muted.load(Ordering::Acquire) {
                for &processor in &self.external_midi_processors {
                    if self.processors[processor].control_only_bypass()
                        || (note_chase_enabled && self.processors[processor].waiting_for_epoch())
                    {
                        continue;
                    }
                    let sent = self.processors[processor].note_on_external(
                        self.hosted_chain.as_deref(),
                        note.key,
                        note.velocity,
                        note.channel,
                        sample_offset,
                    );
                    if sent {
                        self.record_timeline_note(processor, note.channel, note.key, true);
                    }
                }
            }
        }
    }

    // Keep the fixed per-key scratch off the per-sample dispatch stack.
    #[inline(never)]
    fn chase_external_notes(
        &self,
        processor: usize,
        source_sample: i64,
        sample_offset: u32,
        resuming: bool,
    ) {
        let p = &self.processors[processor];
        // Each held voice covers one active note, not all notes of its key.
        // Snapshot before sending: accepted attacks increment this same ledger.
        let mut held = [0u32; TIMELINE_MIDI_NOTE_STATES];
        if resuming && let Some(ledger) = &p.timeline_midi_ledger {
            for (remaining, count) in held.iter_mut().zip(ledger.note_counts.iter()) {
                *remaining = count.load(Ordering::Relaxed);
            }
        }
        for note in &self.midi_notes {
            if !note.active_at(source_sample) {
                continue;
            }
            let remaining = &mut held[usize::from(note.channel) * 128 + usize::from(note.key)];
            if *remaining != 0 {
                *remaining -= 1;
                continue;
            }
            if p.note_on_external(
                self.hosted_chain.as_deref(),
                note.key,
                note.velocity,
                note.channel,
                sample_offset,
            ) {
                self.record_timeline_note(processor, note.channel, note.key, true);
            }
        }
    }

    fn initialize_live_pitch_bend_range(&self, channel: u8, sample_offset: u32) -> bool {
        let channel = channel.min(15);
        let bit = 1_u16 << channel;
        if self.live_pitch_bend_channels.load(Ordering::Acquire) & bit != 0 {
            return true;
        }
        let mut sent = true;
        for (controller, value) in float_core::pitch_bend_range_rpn(self.pitch_bend_range) {
            for &processor in &self.external_midi_processors {
                sent &= self.processors[processor].midi_event_external(
                    self.hosted_chain.as_deref(),
                    MidiEventKind::ControlChange { controller, value },
                    channel,
                    sample_offset,
                );
            }
        }
        if sent {
            self.live_pitch_bend_channels
                .fetch_or(bit, Ordering::Release);
        }
        sent
    }

    fn initialize_pitch_bend_range(&self, sample_offset: u32) {
        if !self.pending_pitch_bend_range.load(Ordering::Acquire) {
            return;
        }
        for &processor in &self.instrument_processors {
            if let CompiledProcessorKind::BuiltIn(instrument) =
                &self.processors[processor].processor
            {
                instrument.set_pitch_bend_range(self.pitch_bend_range);
            }
        }
        let mut sent = true;
        self.for_each_pitch_bend_rpn(|channel, kind| {
            for &processor in &self.external_midi_processors {
                sent &= self.processors[processor].midi_event_external(
                    self.hosted_chain.as_deref(),
                    kind,
                    channel,
                    sample_offset,
                );
            }
        });
        if sent {
            self.pending_pitch_bend_range
                .store(false, Ordering::Release);
        }
    }

    fn for_each_pitch_bend_rpn(&self, dispatch: impl FnMut(u8, MidiEventKind)) {
        float_core::for_each_midi_pitch_bend_rpn(
            self.midi_notes
                .iter()
                .map(|note| note.channel)
                .chain(self.midi_events.iter().map(|event| event.channel)),
            self.pitch_bend_range,
            dispatch,
        );
    }

    fn for_each_controller_chase(
        &self,
        source_sample: i64,
        dispatch: impl FnMut(u8, MidiEventKind),
    ) {
        let events = self
            .midi_events
            .iter()
            .map(|event| float_core::MidiChaseEvent {
                position: event.sample,
                channel: event.channel,
                kind: event.kind,
                muted: event.muted.load(Ordering::Acquire),
            });
        float_core::for_each_midi_track_chase(
            self.midi_notes.iter().map(|note| note.channel),
            events,
            source_sample,
            self.pitch_bend_range,
            dispatch,
        );
    }

    fn apply_mix(&self, timeline_sample: i64, left: &mut f32, right: &mut f32) {
        self.apply_mix_gated(timeline_sample, left, right, &self.audible_by_solo);
    }

    /// フェーダーとパンを適用する。Muteは止めるが、リターンSoloで直接出力だけが
    /// 止まっているトラックのポストセンドは通す（直接出力の遮断は呼び出し側）。
    fn apply_send_mix(&self, timeline_sample: i64, left: &mut f32, right: &mut f32) {
        self.apply_mix_gated(timeline_sample, left, right, &self.send_by_solo);
    }

    fn apply_mix_gated(
        &self,
        timeline_sample: i64,
        left: &mut f32,
        right: &mut f32,
        solo_gate: &AtomicBool,
    ) {
        if self.mute.load(Ordering::Acquire) || !solo_gate.load(Ordering::Acquire) {
            *left = 0.0;
            *right = 0.0;
            return;
        }
        let target_gain = f64::from_bits(self.gain_db_bits.load(Ordering::Acquire));
        let target_pan = f64::from_bits(self.pan_bits.load(Ordering::Acquire));
        let remaining = self.mix_ramp_remaining.load(Ordering::Acquire);
        let (mut gain, mut pan) = if remaining == 0 {
            (db_to_gain(target_gain), target_pan)
        } else {
            let gain_db = f64::from_bits(self.current_gain_db_bits.load(Ordering::Relaxed));
            let pan = f64::from_bits(self.current_pan_bits.load(Ordering::Relaxed));
            let current_gain = db_to_gain(gain_db);
            let target_linear_gain = db_to_gain(target_gain);
            let next_gain = current_gain + (target_linear_gain - current_gain) / remaining as f32;
            let next_gain_db = 20.0 * f64::from(next_gain.max(f32::MIN_POSITIVE)).log10();
            let next_pan = pan + (target_pan - pan) / f64::from(remaining);
            self.current_gain_db_bits
                .store(next_gain_db.to_bits(), Ordering::Relaxed);
            self.current_pan_bits
                .store(next_pan.to_bits(), Ordering::Relaxed);
            self.mix_ramp_remaining
                .store(remaining - 1, Ordering::Release);
            (next_gain, next_pan)
        };
        let sample = timeline_sample.max(0) as u64;
        for automation in &self.track_automation {
            let Some(value) = automation.values.rendered_value(sample) else {
                continue;
            };
            match automation.kind {
                CompiledTrackParamKind::Fader => gain = db_to_gain(value),
                CompiledTrackParamKind::Pan => pan = value.clamp(-1.0, 1.0),
            }
        }
        let pan = pan as f32;
        let left_pan = if pan > 0.0 { 1.0 - pan } else { 1.0 };
        let right_pan = if pan < 0.0 { 1.0 + pan } else { 1.0 };
        *left = apply_gain(*left, gain * left_pan);
        *right = apply_gain(*right, gain * right_pan);
        // A processor that diverges (NaN/±inf) must not poison the whole master sum:
        // NaN + x = NaN would otherwise silence every other track. Branch-only, RT-safe.
        if !left.is_finite() {
            self.nonfinite_samples_before_sanitization
                .fetch_add(1, Ordering::Relaxed);
            *left = 0.0;
        }
        if !right.is_finite() {
            self.nonfinite_samples_before_sanitization
                .fetch_add(1, Ordering::Relaxed);
            *right = 0.0;
        }
        atomic_max_f32(&self.peak_left_bits, left.abs());
        atomic_max_f32(&self.peak_right_bits, right.abs());
    }
}

fn atomic_max_f32(target: &std::sync::atomic::AtomicU32, value: f32) {
    let value = if value.is_finite() { value } else { 0.0 };
    let bits = value.to_bits();
    let mut current = target.load(Ordering::Relaxed);
    while value > f32::from_bits(current) {
        match target.compare_exchange_weak(current, bits, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => break,
            Err(observed) => current = observed,
        }
    }
}

/// Built-in processors carried over from the currently published graph.
///
/// A structural edit (inserting an effect, reordering a chain, changing a clip)
/// compiles a brand new graph, and before phase 0086 that meant brand new
/// processors: a reverb tail, a delay line, and every detector state died on any
/// structural change made while the user was listening. Built-in processors use
/// interior mutability and are only ever rendered by one graph at a time, so the
/// new graph can adopt the live instance instead of building a fresh one.
///
/// Unchanged sandbox processors are retained too, so unrelated edits preserve
/// native windows and live state. The static self-CLAP profile also retains
/// unchanged hosted chains from the graph that is actually rendering.
///
/// An adopted processor is the one the callback is rendering right now, and a
/// compile may be building a graph that is never published — a proposal, a batch
/// the CommandBus goes on to refuse, a compile that fails further down. Adoption
/// is therefore only offered when every parameter the compile would write already
/// holds that value, so compiling can never be audible; publishing is (phase 0086
/// pre-commit review).
#[derive(Default)]
pub struct BuiltinProcessorPool {
    state_lease: Arc<crate::state_lease::StateLease>,
    entries: HashMap<InstanceId, PooledProcessor>,
    clip_readers: HashMap<float_core::ClipId, PooledClipReader>,
    transport_sample: Option<i64>,
    track_delays: HashMap<TrackId, u32>,
    foreign: HashMap<InstanceId, PooledForeignProcessor>,
    hosted: HashMap<TrackId, PooledHostedChain>,
    allow_foreign_mutable_updates: bool,
    lane_edits: std::collections::HashSet<InstanceId>,
    live_clap_history: std::collections::HashSet<InstanceId>,
    propose_clap_updates: bool,
    attempt_local_clap_starts: std::collections::HashSet<InstanceId>,
    offline_start_failures: HashMap<InstanceId, GraphCompileWarning>,
}

struct PooledHostedChain {
    effects: Vec<float_core::EffectInstance>,
    kind: TrackKind,
    sample_rate: u32,
    chain: Arc<RetainedClapChain>,
}

struct PooledClipReader {
    buffer: MediaBuffer,
    cursor: MediaCursor,
    timeline_start: i64,
    timeline_len: usize,
    source_start: usize,
    source_len: usize,
    reversed: bool,
    looped: bool,
    loop_phase: usize,
}

struct PooledForeignProcessor {
    clap_lanes: Vec<float_core::AutomationLane>,
    clap_binary: Option<ClapBinary>,
    bypass_delay: Option<Arc<crate::bus_stage::RouteDelay>>,
    stage: Option<Arc<ForeignStage>>,
    effect: float_core::EffectInstance,
    sample_rate: u32,
    processor: Arc<SandboxGainChain>,
    timeline_midi_ledger: Arc<TimelineMidiLedger>,
}

struct PooledProcessor {
    bypass_delay: Option<Arc<crate::bus_stage::RouteDelay>>,
    plugin_id: String,
    sample_rate: u32,
    /// Parameters the processor holds, or `None` when they cannot be predicted.
    live_params: Option<BTreeMap<String, f64>>,
    /// ADR-0090: media the processor was built with. A changed assignment means
    /// a different instrument, so the processor cannot be adopted.
    media_slots: Vec<Option<float_core::MediaId>>,
    processor: Arc<RtPluginProcessor>,
    timeline_midi_ledger: Option<Arc<TimelineMidiLedger>>,
    /// Semantic Bus fader profile only: the live lane program of an automated instance.
    automated: Option<AutomatedBuiltinProgram>,
}

/// Plug-in lanes a live graph accepted for one processor, as compiled points.
type AcceptedLanes = [(String, Vec<CompiledAutomationPoint>)];

/// What a live automated built-in renders from, captured from its committed project.
///
/// The automated parameter's current value depends on where the lane was last
/// evaluated, so equality here never means that a compile may write a value. It
/// only means the next graph would drive the same instance from the same program.
struct AutomatedBuiltinProgram {
    effect: float_core::EffectInstance,
    lanes: Vec<float_core::AutomationLane>,
    tempo_map: TempoMap,
    /// Lanes the live graph accepted for this processor, as compiled points.
    accepted: Vec<(String, Vec<CompiledAutomationPoint>)>,
}

impl BuiltinProcessorPool {
    /// A latency replan is still the same offline pass; keep failed starts (and
    /// their diagnostics) rather than asking a different child to try again.
    /// A warning alone is not proof of a failed start: built-in stages can keep
    /// running with their defaults when a stored parameter is rejected.
    pub(crate) fn with_offline_start_failures(mut self, graph: &CompiledGraph) -> Self {
        self.offline_start_failures
            .extend(graph.warnings().iter().filter_map(|warning| {
                if matches!(
                    warning.code,
                    "plugin_unavailable"
                        | "plugin_instantiate_failed"
                        | "plugin_state_load_failed"
                        | "plugin_parameter_invalid"
                ) && !graph
                    .tracks
                    .iter()
                    .flat_map(|track| &track.processors)
                    .any(|processor| processor.instance_id == warning.instance_id)
                {
                    Some((warning.instance_id, warning.clone()))
                } else {
                    None
                }
            }));
        self
    }

    #[cfg(test)]
    pub(crate) fn insert_sandbox_for_test(
        &mut self,
        effect: &float_core::EffectInstance,
        sample_rate: u32,
        processor: Arc<SandboxGainChain>,
    ) {
        self.foreign.insert(
            effect.id(),
            PooledForeignProcessor {
                effect: effect.clone(),
                sample_rate,
                processor,
                timeline_midi_ledger: Arc::new(TimelineMidiLedger::new()),
                bypass_delay: None,
                stage: None,
                clap_binary: None,
                clap_lanes: Vec::new(),
            },
        );
    }

    /// Removes built-in processors while retaining reusable foreign instances.
    ///
    /// Proposal compilation may reuse an unchanged sandboxed plug-in, avoiding
    /// an expensive child restart, but must not adopt mutable built-in DSP state:
    /// compiling a draft that is later rejected cannot affect live audio.
    pub fn without_builtins(mut self) -> Self {
        self.entries.clear();
        self.hosted.clear();
        self
    }

    pub(crate) fn without_external_clap(mut self) -> Self {
        self.foreign
            .retain(|_, entry| !entry.processor.is_clap_child());
        self
    }

    /// Replaces the reusable foreign processors with those offered by `other`.
    ///
    /// Built-in processors, clip readers, and the state lease stay with this pool's
    /// source graph, the one the callback renders; foreign processors follow the
    /// published graph and the project that describes it.
    pub(crate) fn with_foreign_from(mut self, other: Self) -> Self {
        self.foreign = other.foreign;
        self
    }

    /// Allows commit-time adoption when only enabled state or existing parameter
    /// values changed. The caller must apply parameter changes after publication.
    /// Proposal compilation must keep this disabled.
    pub(crate) fn with_foreign_mutable_updates(mut self) -> Self {
        self.allow_foreign_mutable_updates = true;
        self
    }

    /// Removes foreign processors which the caller explicitly wants to recreate.
    ///
    /// Keeping the rest of the pool lets a targeted retry replace one sandbox
    /// generation without restarting healthy plug-ins elsewhere in the project.
    pub fn without_foreign_instances(
        mut self,
        instances: impl IntoIterator<Item = InstanceId>,
    ) -> Self {
        for instance in instances {
            self.foreign.remove(&instance);
            self.hosted
                .retain(|_, entry| !entry.effects.iter().any(|effect| effect.id() == instance));
        }
        self
    }

    pub(crate) fn clap_replacement_source_binary(
        &self,
        effect: &float_core::EffectInstance,
        chain: &Arc<SandboxGainChain>,
    ) -> Option<ClapBinary> {
        let source = self.foreign.get(&effect.id())?;
        (Arc::ptr_eq(&source.processor, chain)
            && source.effect.plugin_id() == effect.plugin_id()
            && source.effect.stable_slot_id() == effect.stable_slot_id()
            && source.effect.state_ref() == effect.state_ref()
            && source.effect.media_slots() == effect.media_slots())
        .then(|| source.clap_binary.clone())
        .flatten()
    }

    // Only lane transitions whose parameter writes are reserved separately.
    pub(crate) fn with_lane_edits(mut self, instances: impl Iterator<Item = InstanceId>) -> Self {
        self.lane_edits.extend(instances);
        self
    }
    pub(crate) fn live_clap_history(mut self, instances: impl Iterator<Item = InstanceId>) -> Self {
        self.live_clap_history.extend(instances);
        self
    }
    // These private children are mandatory for an edit or proposal. A startup
    // failure rejects the attempt and must not poison the still-live slot.
    // Already-known failures remain untouched and still participate in lookup.
    pub(crate) fn with_attempt_local_clap_starts(
        mut self,
        ids: impl Iterator<Item = InstanceId>,
    ) -> Self {
        self.attempt_local_clap_starts.extend(ids);
        self
    }

    pub(crate) fn proposing_clap_updates(mut self) -> Self {
        self.propose_clap_updates = true;
        self
    }

    fn adopt_foreign(
        &self,
        effect: &float_core::EffectInstance,
        sample_rate: u32,
        block_frames: usize,
        clap_binary: Option<&ClapBinary>,
        offline_rendering: bool,
    ) -> Option<(Arc<SandboxGainChain>, Arc<TimelineMidiLedger>)> {
        let entry = self.foreign.get(&effect.id())?;
        // An offline control reply was abandoned and its child reaped. Unlike a
        // crashed processor, it should be instantiated normally on the next pass.
        if offline_rendering && entry.processor.retired_after_offline_cancel() {
            return None;
        }
        let same_processor_identity = entry.clap_binary.as_ref() == clap_binary
            && entry.effect.plugin_id() == effect.plugin_id()
            && entry.effect.stable_slot_id() == effect.stable_slot_id()
            && entry.effect.state_ref() == effect.state_ref()
            && entry.effect.latency_samples() == effect.latency_samples()
            && entry.effect.media_slots() == effect.media_slots();
        let same_mutable_parameter_shape = entry.effect.params().keys().eq(effect.params().keys())
            || (entry.processor.is_clap_child()
                && entry.effect.params().keys().all(|k| {
                    effect.params().contains_key(k) || self.live_clap_history.contains(&effect.id())
                }));
        let mutable_state_changed =
            entry.effect.enabled() != effect.enabled() || entry.effect.params() != effect.params();
        (same_processor_identity
            && (entry.effect == *effect
                || (self.lane_edits.contains(&effect.id())
                    && (self.allow_foreign_mutable_updates
                        || entry.effect.enabled() == effect.enabled()))
                || ((self.allow_foreign_mutable_updates
                    || (self.propose_clap_updates && entry.processor.is_clap_child()))
                    && same_mutable_parameter_shape
                    && mutable_state_changed))
            && entry.sample_rate == sample_rate
            && entry.processor.block_frames() >= block_frames)
            .then(|| {
                (
                    Arc::clone(&entry.processor),
                    Arc::clone(&entry.timeline_midi_ledger),
                )
            })
    }

    /// Returns the live processor for one effect instance, if it still matches.
    ///
    /// The plug-in id and sample rate must agree: a re-instantiated effect or a
    /// sample-rate change has to build a processor from scratch. The parameters
    /// must agree too, so that adopting writes nothing: an effect whose values
    /// this compile changes is rebuilt instead, and only the publish of the new
    /// graph makes that change audible.
    fn adopt(
        &self,
        instance: InstanceId,
        plugin_id: &str,
        sample_rate: u32,
        params: &BTreeMap<String, f64>,
        media_slots: &[Option<float_core::MediaId>],
    ) -> Option<Arc<RtPluginProcessor>> {
        let entry = self.entries.get(&instance)?;
        (entry.plugin_id == plugin_id
            && entry.sample_rate == sample_rate
            && entry.live_params.as_ref() == Some(params)
            && entry.media_slots == media_slots)
            .then(|| Arc::clone(&entry.processor))
    }

    /// Returns a live automated built-in whose whole input program is unchanged.
    ///
    /// The effect instance (base parameters, media, no state blob),
    /// every active lane driving it, and the tempo map that resolves those lanes
    /// must equal the live ones. Music alone may change enabled state, which lives
    /// on the compiled wrapper, not the adopted DSP. The caller must not write any parameter to the
    /// returned processor and may only reuse lanes listed in the returned slice.
    fn adopt_automated<'a>(
        &self,
        effect: &float_core::EffectInstance,
        sample_rate: u32,
        tempo_map: &TempoMap,
        lanes: impl Iterator<Item = &'a float_core::AutomationLane>,
        allow_bypass_change: bool,
    ) -> Option<(Arc<RtPluginProcessor>, &AcceptedLanes)> {
        let entry = self.entries.get(&effect.id())?;
        let program = entry.automated.as_ref()?;
        (effect.state_ref().is_none()
            && entry.plugin_id == effect.plugin_id().id
            && entry.sample_rate == sample_rate
            && entry.media_slots == effect.media_slots()
            && (program.effect == *effect
                || (allow_bypass_change
                    && program.effect.id() == effect.id()
                    && program.effect.plugin_id() == effect.plugin_id()
                    && program.effect.stable_slot_id() == effect.stable_slot_id()
                    && program.effect.params() == effect.params()
                    && program.effect.state_ref() == effect.state_ref()
                    && program.effect.latency_samples() == effect.latency_samples()
                    && program.effect.media_slots() == effect.media_slots()))
            && program.tempo_map == *tempo_map
            && program.lanes.iter().eq(lanes))
        .then(|| (Arc::clone(&entry.processor), program.accepted.as_slice()))
    }

    /// Returns whether a built-in processor for `instance` is offered for adoption.
    pub fn offers_builtin(&self, instance: InstanceId) -> bool {
        self.entries.contains_key(&instance)
    }

    /// Returns true when nothing can be adopted from this pool.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.foreign.is_empty()
    }
}

struct CompiledProcessor {
    /// Music's fixed-latency dry path. Warmed even while active;
    /// retained with an adopted instance, never allocated on RT.
    bypass_delay: Option<Arc<crate::bus_stage::RouteDelay>>,
    instance_id: InstanceId,
    /// Plug-in identifier, kept for control-side processor reuse. Never read on RT.
    plugin_id: String,
    latency_samples: std::sync::atomic::AtomicU32,
    /// RT-visible bypass, so `SetEffectEnabled` never has to rebuild the graph.
    ///
    /// A bypassed processor keeps its instance and its DSP memory.
    /// Compiling the effect away instead would destroy that memory on
    /// every toggle (phase 0086).
    bypassed: AtomicBool,
    processor: CompiledProcessorKind,
    /// Timeline-owned MIDI state for instruments and MIDI-capable plug-ins.
    /// The pool carries this ledger with retained foreign processor instances.
    timeline_midi_ledger: Option<Arc<TimelineMidiLedger>>,
    /// Editor metering captured around built-in processing; `None` for hosted processors.
    meter: Option<Arc<crate::metering::InstanceMeterTap>>,
    /// Set when an editor preview wrote a value the committed project does not hold,
    /// so the next compile rebuilds this processor instead of adopting it.
    previewed: AtomicBool,
}

// Three independent bits per channel: program, bank MSB and bank LSB.
fn selection_bit(channel: u8, kind: MidiEventKind) -> u64 {
    let bit = match kind {
        MidiEventKind::ProgramChange { .. } => 1,
        MidiEventKind::ControlChange { controller: 0, .. } => 2,
        MidiEventKind::ControlChange { controller: 32, .. } => 4,
        _ => 0,
    };
    bit << (3 * channel.min(15))
}

pub(crate) struct TimelineMidiLedger {
    selection: AtomicU64,
    chase_on_resume: AtomicBool,
    waiting_for_epoch: AtomicBool,
    pub(crate) note_counts: Box<[AtomicU32; TIMELINE_MIDI_NOTE_STATES]>,
    pub(crate) sustain: AtomicU16,
}

impl TimelineMidiLedger {
    fn holds(&self, note: &CompiledMidiNote) -> bool {
        self.note_counts[usize::from(note.channel) * 128 + usize::from(note.key)]
            .load(Ordering::Relaxed)
            != 0
    }

    pub(crate) fn new() -> Self {
        Self {
            selection: AtomicU64::new(0),
            chase_on_resume: AtomicBool::new(false),
            waiting_for_epoch: AtomicBool::new(false),
            note_counts: Box::new(std::array::from_fn(|_| AtomicU32::new(0))),
            sustain: AtomicU16::new(0),
        }
    }
}

#[cfg(test)]
fn for_each_controller_chase(
    events: &[CompiledMidiEvent],
    source_sample: i64,
    dispatch: impl FnMut(u8, MidiEventKind),
) {
    let events = events.iter().map(|event| float_core::MidiChaseEvent {
        position: event.sample,
        channel: event.channel,
        kind: event.kind,
        muted: event.muted.load(Ordering::Acquire),
    });
    float_core::for_each_midi_controller_chase(events, source_sample, dispatch);
}

enum CompiledProcessorKind {
    BuiltIn(Arc<RtPluginProcessor>),
    SandboxGain(Arc<SandboxGainChain>),
    Hosted {
        chain_index: usize,
        kind: HostedProcessorKind,
    },
}

fn midi_event_bytes(kind: MidiEventKind, channel: u8) -> [u8; 3] {
    let channel = channel.min(15);
    match kind {
        MidiEventKind::PitchBend { value } => {
            let value = value.min(16_383);
            [
                0xE0 | channel,
                (value & 0x7f) as u8,
                ((value >> 7) & 0x7f) as u8,
            ]
        }
        MidiEventKind::ControlChange { controller, value } => {
            [0xB0 | channel, controller.min(127), value.min(127)]
        }
        MidiEventKind::ChannelPressure { value } => [0xD0 | channel, value.min(127), 0],
        MidiEventKind::ProgramChange { program } => [0xC0 | channel, program.min(127), 0],
    }
}

impl CompiledProcessor {
    fn matches_hosted_automation_parameter(
        &self,
        parameter: crate::event::RtPluginParameter,
        lane_parameter: &str,
    ) -> bool {
        let crate::event::RtPluginParameter::ClapParamId(id) = parameter else {
            return false;
        };
        matches!(&self.processor, CompiledProcessorKind::Hosted { kind, .. }
            if kind.parameter_id(lane_parameter) == Some(id))
    }

    fn parameter_requires_output_transition(&self, parameter: &str) -> bool {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                !processor.parameter_is_smoothed(parameter)
            }
            CompiledProcessorKind::SandboxGain(_) | CompiledProcessorKind::Hosted { .. } => true,
        }
    }

    fn parameter_affects_latency(&self, parameter: &str) -> bool {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                processor.parameter_affects_latency(parameter)
            }
            CompiledProcessorKind::SandboxGain(_) | CompiledProcessorKind::Hosted { .. } => false,
        }
    }

    fn is_instrument(&self) -> bool {
        matches!(&self.processor, CompiledProcessorKind::BuiltIn(processor) if processor.is_instrument())
    }

    fn note_on_scoped(&self, note: u8, velocity: u8, channel: u8, live: bool) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.note_on_scoped(note, velocity, channel, live);
        }
    }

    fn note_off_scoped(&self, note: u8, channel: u8, live: bool) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.note_off_scoped(note, channel, live);
        }
    }

    fn has_live_notes(&self) -> bool {
        matches!(&self.processor, CompiledProcessorKind::BuiltIn(processor) if processor.has_live_notes())
    }

    fn midi_event_scoped(&self, kind: MidiEventKind, channel: u8, live: bool) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            match kind {
                MidiEventKind::PitchBend { value } => processor.pitch_bend(value.min(16_383)),
                MidiEventKind::ControlChange { controller, value } => {
                    processor.control_change_scoped(
                        controller.min(127),
                        value.min(127),
                        channel,
                        live,
                    );
                }
                MidiEventKind::ChannelPressure { value } => {
                    processor.channel_pressure(value.min(127));
                }
                MidiEventKind::ProgramChange { .. } => {}
            }
        }
    }

    fn midi_event_external(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        kind: MidiEventKind,
        channel: u8,
        sample_offset: u32,
    ) -> bool {
        let data = midi_event_bytes(kind, channel);
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_midi_event(
                        *chain_index,
                        RetainedMidiEvent {
                            sample_offset,
                            channel,
                            message: RetainedMidiMessage::Raw(data),
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset,
                    data,
                })
            }
            CompiledProcessorKind::BuiltIn(_) => false,
        }
    }

    fn note_on_external(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        note: u8,
        velocity: u8,
        channel: u8,
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_note_event(
                        *chain_index,
                        RetainedNoteEvent {
                            sample_offset,
                            channel,
                            key: note,
                            velocity,
                            note_on: true,
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_note_event(float_plugin_sandbox::SandboxNoteEvent {
                    channel,
                    sample_offset,
                    key: note,
                    velocity,
                    note_on: true,
                })
            }
            CompiledProcessorKind::BuiltIn(_) => false,
        }
    }

    fn note_off_external(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        note: u8,
        channel: u8,
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::Hosted { chain_index, .. } => {
                hosted_chain.is_some_and(|chain| {
                    chain.push_note_event(
                        *chain_index,
                        RetainedNoteEvent {
                            sample_offset,
                            channel,
                            key: note,
                            velocity: 0,
                            note_on: false,
                        },
                    )
                })
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.push_note_event(float_plugin_sandbox::SandboxNoteEvent {
                    channel,
                    sample_offset,
                    key: note,
                    velocity: 0,
                    note_on: false,
                })
            }
            CompiledProcessorKind::BuiltIn(_) => false,
        }
    }

    fn reset_instrument(&self) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.reset_instrument();
        }
    }

    fn reset_for_offline_render(&self) -> Result<(), GraphCompileError> {
        if let Some(delay) = &self.bypass_delay {
            // Control-side reset, bounded by the prepared dry latency. Flush only
            // this graph's history under the same lease as the processor reset.
            for _ in 0..delay.delay() {
                delay.process(0.0, 0.0);
            }
        }
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                processor.reset_state();
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                processor.reset_for_offline_render().map_err(|error| {
                    if matches!(error, float_plugin_sandbox::SandboxError::OfflineCancelled) {
                        return GraphCompileError::OfflineCancelled;
                    }
                    GraphCompileError::PluginStateCapture {
                        instance: self.instance_id,
                        message: format!("offline processor reset failed: {error}"),
                    }
                })?
            }
            CompiledProcessorKind::Hosted { .. } => {}
        }
        Ok(())
    }

    fn set_tempo(&self, bpm: f64) {
        if let CompiledProcessorKind::BuiltIn(processor) = &self.processor {
            processor.set_tempo(bpm);
        }
    }

    fn latency_samples(&self) -> u32 {
        self.latency_samples.load(Ordering::Acquire)
    }

    fn raw_latency_samples(&self) -> u32 {
        match &self.processor {
            CompiledProcessorKind::SandboxGain(chain) => chain.raw_latency_samples(),
            CompiledProcessorKind::BuiltIn(processor) => processor.latency_samples(),
            CompiledProcessorKind::Hosted { .. } => self.latency_samples(),
        }
    }

    fn is_bypassed(&self) -> bool {
        self.bypassed.load(Ordering::Acquire)
    }

    fn waiting_for_epoch(&self) -> bool {
        self.timeline_midi_ledger
            .as_ref()
            .is_some_and(|ledger| ledger.waiting_for_epoch.load(Ordering::Relaxed))
    }

    fn control_only_bypass(&self) -> bool {
        self.bypass_delay.is_none()
            && self.is_bypassed()
            && matches!(self.processor, CompiledProcessorKind::SandboxGain(_))
    }

    fn set_bypassed(&self, bypassed: bool) {
        if !bypassed
            && self.control_only_bypass()
            && let Some(ledger) = &self.timeline_midi_ledger
        {
            ledger.chase_on_resume.store(true, Ordering::Release);
        }
        self.bypassed.store(bypassed, Ordering::Release);
    }

    fn music_rt_parameter_domain_matches(
        &self,
        parameter: crate::event::RtPluginParameter,
    ) -> bool {
        use crate::event::RtPluginParameter;
        use float_plugin_sandbox::SandboxParameterDomain;
        match (&self.processor, parameter) {
            (CompiledProcessorKind::BuiltIn(_), _) => parameter.builtin_id().is_some(),
            (CompiledProcessorKind::Hosted { .. }, RtPluginParameter::ClapParamId(_)) => true,
            (CompiledProcessorKind::SandboxGain(chain), kind) if chain.is_clap_child() => {
                matches!(kind, RtPluginParameter::ClapParamId(_))
            }
            (CompiledProcessorKind::SandboxGain(chain), RtPluginParameter::AuParamId(id)) => chain
                .plugin_parameters()
                .iter()
                .any(|p| p.id == id && p.value_domain == SandboxParameterDomain::Plain),
            (CompiledProcessorKind::SandboxGain(chain), RtPluginParameter::Vst3ParamId(id)) => {
                chain
                    .plugin_parameters()
                    .iter()
                    .any(|p| p.id == id && p.value_domain == SandboxParameterDomain::Normalized)
            }
            _ => false,
        }
    }

    fn music_parameter_value_is_safe(&self, parameter: &str, value: f64) -> bool {
        let backend = match self.processor {
            CompiledProcessorKind::BuiltIn(_) => float_core::PluginBackendKind::BuiltIn,
            CompiledProcessorKind::Hosted { .. } => float_core::PluginBackendKind::Clap,
            CompiledProcessorKind::SandboxGain(ref chain) => {
                if chain.is_clap_child() {
                    return external_clap_parameter_id(parameter)
                        .is_some_and(|id| chain.clap_lane_is_valid(id, std::iter::once(value)));
                }
                let raw = parameter
                    .strip_prefix("vst3:")
                    .or_else(|| parameter.strip_prefix("au:"))
                    .unwrap_or(parameter);
                let Ok(id) = raw.parse::<u32>() else {
                    return false;
                };
                return chain
                    .plugin_parameters()
                    .iter()
                    .find(|p| p.id == id)
                    .is_some_and(|p| {
                        use float_plugin_sandbox::SandboxParameterDomain;
                        let domain_matches = match p.value_domain {
                            SandboxParameterDomain::Normalized => !parameter.starts_with("au:"),
                            // AU instruments take plain values like AU effects; the
                            // shared child applies both through AudioUnitSetParameter.
                            SandboxParameterDomain::Plain => !parameter.starts_with("vst3:"),
                            SandboxParameterDomain::Unknown => false,
                        };
                        domain_matches
                            && p.native_flags.is_some()
                            && p.automatable
                            && !p.read_only
                            && value.is_finite()
                            && p.min_plain.is_finite()
                            && p.max_plain.is_finite()
                            && (p.min_plain..=p.max_plain).contains(&value)
                    });
            }
        };
        music_fixed_bounds(backend, &self.plugin_id, parameter)
            .is_some_and(|(min, max)| value.is_finite() && (min..=max).contains(&value))
    }

    fn set_parameter_event_rt(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        parameter: crate::event::RtPluginParameter,
        value: f64,
        sample_offset: u32,
    ) -> bool {
        if let Some(parameter) = parameter.builtin_id() {
            return self.set_parameter_rt(hosted_chain, parameter, value, sample_offset);
        }
        match (&self.processor, parameter) {
            (
                CompiledProcessorKind::SandboxGain(processor),
                crate::event::RtPluginParameter::ClapParamId(parameter_id),
            ) if processor.is_clap_child() => {
                processor.push_parameter_event(SandboxParameterEvent {
                    sample_offset,
                    parameter_id,
                    value,
                })
            }
            (
                CompiledProcessorKind::SandboxGain(processor),
                crate::event::RtPluginParameter::Vst3ParamId(parameter_id)
                | crate::event::RtPluginParameter::AuParamId(parameter_id),
            ) if !processor.is_clap_child() => {
                processor.push_parameter_event(SandboxParameterEvent {
                    sample_offset,
                    parameter_id,
                    value,
                })
            }
            (
                CompiledProcessorKind::Hosted { chain_index, .. },
                crate::event::RtPluginParameter::ClapParamId(parameter_id),
            ) => hosted_chain.is_some_and(|chain| {
                chain.push_parameter_event(
                    *chain_index,
                    RetainedParameterEvent {
                        sample_offset,
                        parameter_id,
                        value,
                    },
                )
            }),
            (CompiledProcessorKind::Hosted { chain_index, .. }, _) => {
                if let Some(chain) = hosted_chain {
                    chain.record_parameter_input_loss(*chain_index, None);
                }
                false
            }
            _ => false,
        }
    }

    fn set_parameter_rt(
        &self,
        hosted_chain: Option<&RetainedClapChain>,
        parameter: &str,
        value: f64,
        sample_offset: u32,
    ) -> bool {
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                let changed = processor.set_parameter_rt(parameter, value);
                if changed {
                    self.latency_samples
                        .store(processor.latency_samples(), Ordering::Release);
                }
                changed
            }
            CompiledProcessorKind::SandboxGain(processor) => {
                let Some(parameter_id) = (if processor.is_clap_child() {
                    external_clap_parameter_id(parameter)
                } else {
                    sandbox_parameter_id(parameter)
                }) else {
                    return false;
                };
                processor.push_parameter_event(SandboxParameterEvent {
                    sample_offset,
                    parameter_id,
                    value,
                })
            }
            CompiledProcessorKind::Hosted { chain_index, kind } => {
                let Some(parameter_id) = kind.parameter_id(parameter) else {
                    if let Some(chain) = hosted_chain {
                        chain.record_parameter_input_loss(*chain_index, None);
                    }
                    return false;
                };
                // The legacy adapter wrapper records any rejected generated/direct
                // point for this member+ID. Automation and initial/control callers
                // therefore cannot silently turn a false into a capture receipt.
                hosted_chain.is_some_and(|chain| {
                    chain.push_parameter_event(
                        *chain_index,
                        RetainedParameterEvent {
                            sample_offset,
                            parameter_id,
                            value,
                        },
                    )
                })
            }
        }
    }

    fn process_frame(&self, left: &mut f32, right: &mut f32) {
        let dry = self
            .bypass_delay
            .as_ref()
            .map(|delay| delay.process(*left, *right));
        if self.is_bypassed() {
            if let Some((dry_left, dry_right)) = dry {
                *left = dry_left;
                *right = dry_right;
            }
            return;
        }
        match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => {
                if let Some(meter) = &self.meter {
                    meter.capture_input(*left, *right);
                    processor.process_frame(left, right);
                    meter.capture_output(*left, *right);
                } else {
                    processor.process_frame(left, right);
                }
            }
            CompiledProcessorKind::SandboxGain(_) => {}
            CompiledProcessorKind::Hosted { .. } => {}
        }
    }

    /// Processes a bounded planar slice in place while the caller supplies frame context.
    /// A malformed shape is rejected before touching processor state.
    fn process_planar_block(
        &self,
        left: &[std::sync::atomic::AtomicU32],
        right: &[std::sync::atomic::AtomicU32],
        frames: usize,
        mut prepare_frame: impl FnMut(usize),
    ) -> bool {
        if frames > left.len() || frames > right.len() {
            return false;
        }
        for frame in 0..frames {
            prepare_frame(frame);
            let mut left_sample = crate::bus_stage::load(left, frame);
            let mut right_sample = crate::bus_stage::load(right, frame);
            self.process_frame(&mut left_sample, &mut right_sample);
            crate::bus_stage::store(left, frame, left_sample);
            crate::bus_stage::store(right, frame, right_sample);
        }
        true
    }

    /// Drains the processor into every reader's hold, then takes `reader`'s share.
    fn take_gain_reduction(&self, reader: crate::metering::GainReductionReader) -> Option<f32> {
        let gain = match &self.processor {
            CompiledProcessorKind::BuiltIn(processor) => processor.take_gain_reduction()?,
            CompiledProcessorKind::SandboxGain(_) | CompiledProcessorKind::Hosted { .. } => {
                return None;
            }
        };
        Some(match &self.meter {
            Some(meter) => {
                meter.fold_gain_reduction(gain);
                meter.take_gain_reduction(reader)
            }
            None => gain,
        })
    }
}

#[derive(Clone, Copy)]
enum HostedProcessorKind {
    Eq,
    Compressor,
}

impl HostedProcessorKind {
    fn from_plugin_id(plugin_id: &str) -> Option<Self> {
        match plugin_id {
            "dev.floatdaw.self-eq" => Some(Self::Eq),
            "dev.floatdaw.self-comp" => Some(Self::Compressor),
            _ => None,
        }
    }

    fn parameter_id(self, parameter: &str) -> Option<u32> {
        match (self, parameter) {
            (Self::Eq, "low_gain_db") => Some(0),
            (Self::Eq, "mid_gain_db") => Some(1),
            (Self::Eq, "mid_frequency_hz") => Some(2),
            (Self::Eq, "high_gain_db") => Some(3),
            (Self::Compressor, "threshold_db") => Some(0),
            (Self::Compressor, "ratio") => Some(1),
            (Self::Compressor, "attack_ms") => Some(2),
            (Self::Compressor, "release_ms") => Some(3),
            (Self::Compressor, "makeup_gain_db") => Some(4),
            _ => None,
        }
    }
}

struct CompiledAutomation {
    processor: usize,
    parameter: String,
    values: CompiledAutomationValues,
    /// Frames between generated points queued to a VST3/AU sandbox; see
    /// [`native_automation_event_stride`]. Always at least one.
    native_event_stride: usize,
}

impl CompiledAutomation {
    fn matches_rt_parameter(&self, parameter: crate::event::RtPluginParameter) -> bool {
        use crate::event::RtPluginParameter;
        match parameter {
            RtPluginParameter::Vst3ParamId(id) => {
                self.parameter
                    .strip_prefix("vst3:")
                    .unwrap_or(&self.parameter)
                    .parse::<u32>()
                    .ok()
                    == Some(id)
            }
            RtPluginParameter::AuParamId(id) => {
                self.parameter
                    .strip_prefix("au:")
                    .unwrap_or(&self.parameter)
                    .parse::<u32>()
                    .ok()
                    == Some(id)
            }
            RtPluginParameter::ClapParamId(id) => self.parameter.parse::<u32>().ok() == Some(id),
            _ => false,
        }
    }

    fn apply_write(&self, write: AutomationWrite, value: f64) {
        self.values.apply_write(write, value);
    }

    fn rendered_value(&self, sample: u64) -> Option<f64> {
        self.values.rendered_value(sample)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutomationValueOrigin {
    Generated,
    Manual,
}

struct CompiledAutomationValues {
    points: Vec<CompiledAutomationPoint>,
    write_state: AtomicU8,
    manual_value: AtomicU64,
}

use float_core::AutomationLane as Lane;
pub(crate) fn lane_value(project: &Project, lane: &Lane, pos: u64) -> Option<f64> {
    CompiledAutomationValues::new(lane_points(project, lane)).value_at(pos)
}
fn lane_points(project: &Project, lane: &Lane) -> Vec<CompiledAutomationPoint> {
    let mut points = lane
        .points()
        .iter()
        .map(|point| CompiledAutomationPoint {
            sample: point
                .at
                .resolve_to_sample(project.meta().tempo_map())
                .get()
                .max(0) as u64,
            value: point.value,
            curve: point.curve,
        })
        .collect::<Vec<_>>();
    points.sort_by_key(|point| point.sample);
    points
}
impl CompiledAutomationValues {
    fn new(points: Vec<CompiledAutomationPoint>) -> Self {
        Self {
            points,
            write_state: AtomicU8::new(0),
            manual_value: AtomicU64::new(0.0_f64.to_bits()),
        }
    }

    fn value_at(&self, sample: u64) -> Option<f64> {
        let first = self.points.first()?;
        if sample <= first.sample {
            return Some(first.value);
        }
        let index = self.points.partition_point(|point| point.sample <= sample);
        let Some(right) = self.points.get(index) else {
            return self.points.last().map(|point| point.value);
        };
        let left = self.points[index - 1];
        let span = right.sample.saturating_sub(left.sample);
        if span == 0 {
            return Some(right.value);
        }
        let position = sample.saturating_sub(left.sample);
        let amount = position as f64 / span as f64;
        let shaped = match left.curve {
            CurveShape::Linear => amount,
            CurveShape::Hold => return Some(left.value),
            CurveShape::Bezier { tension } => cubic_ease(amount, tension),
        };
        Some(left.value + (right.value - left.value) * shaped)
    }

    fn apply_write(&self, write: AutomationWrite, value: f64) {
        match write {
            AutomationWrite::Touch => {
                self.manual_value.store(value.to_bits(), Ordering::Release);
                self.write_state.store(1, Ordering::Release);
            }
            AutomationWrite::TouchEnd | AutomationWrite::Resume => {
                self.write_state.store(0, Ordering::Release);
            }
            AutomationWrite::Latch | AutomationWrite::LatchEnd => {
                if write == AutomationWrite::Latch {
                    self.manual_value.store(value.to_bits(), Ordering::Release);
                }
                self.write_state.store(2, Ordering::Release);
            }
            AutomationWrite::Suspend => {
                self.manual_value.store(value.to_bits(), Ordering::Release);
                self.write_state.store(3, Ordering::Release);
            }
            AutomationWrite::Commit => {}
        }
    }

    fn rendered_value(&self, sample: u64) -> Option<f64> {
        self.rendered_value_with_origin(sample)
            .map(|(value, _)| value)
    }

    fn rendered_value_with_origin(&self, sample: u64) -> Option<(f64, AutomationValueOrigin)> {
        // Value and provenance must follow the same write-state observation:
        // a Touch/Latch/Suspend override is not replayable content automation.
        match self.write_state.load(Ordering::Acquire) {
            0 => self
                .value_at(sample)
                .map(|value| (value, AutomationValueOrigin::Generated)),
            1..=3 => Some((
                f64::from_bits(self.manual_value.load(Ordering::Acquire)),
                AutomationValueOrigin::Manual,
            )),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CompiledAutomationPoint {
    sample: u64,
    value: f64,
    curve: CurveShape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CompiledTrackParamKind {
    Fader,
    Pan,
}

struct CompiledTrackParam {
    kind: CompiledTrackParamKind,
    values: CompiledAutomationValues,
}

fn cubic_ease(t: f64, tension: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    let tension = if tension.is_finite() {
        tension.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    let weight = tension.abs();
    let cubic = if tension >= 0.0 {
        t * t * t
    } else {
        let inverse = 1.0 - t;
        1.0 - inverse * inverse * inverse
    };
    t + (cubic - t) * weight
}

/// A track chain split into per-sample built-in runs and block-staged sandboxes.
///
/// Processors before the first sandbox keep running inside the per-sample source
/// render, exactly as on an unstaged track. Everything from the first sandbox on
/// runs once per block in declaration order, so a second foreign instance or a
/// built-in after a foreign one is processed rather than skipped.
struct StagedChain {
    /// Processor index of the first sandboxed plug-in.
    first_foreign: usize,
    segments: Vec<StageSegment>,
    plane_left: Vec<AtomicU32>,
    plane_right: Vec<AtomicU32>,
}

impl StagedChain {
    fn allocated_bytes(&self) -> usize {
        let atomic = std::mem::size_of::<AtomicU32>();
        checked_payload_sum([
            checked_payload_product(self.plane_left.len(), atomic),
            checked_payload_product(self.plane_right.len(), atomic),
            checked_payload_sum(self.segments.iter().map(|segment| match segment {
                StageSegment::Foreign(stage) => {
                    let buses = [&stage.inputs, &stage.outputs, &stage.aligned];
                    checked_payload_sum(buses.iter().flat_map(|set| set.iter()).map(|bus| {
                        checked_payload_product(
                            bus.left().len().saturating_add(bus.right().len()),
                            atomic,
                        )
                    }))
                    .saturating_add(checked_payload_product(stage.previous_left.len(), atomic))
                    .saturating_add(checked_payload_product(stage.previous_right.len(), atomic))
                    .saturating_add(checked_payload_sum(
                        stage
                            .fifos
                            .iter()
                            .flat_map(|pair| pair.iter())
                            .map(crate::bus_stage::LatencyFifo::allocated_bytes),
                    ))
                }
                StageSegment::BuiltIn { .. } => 0,
            })),
        ])
    }
}

enum StageSegment {
    /// Built-in processors `start..end`, run per sample.
    BuiltIn { start: usize, end: usize },
    /// One sandboxed plug-in instance.
    Foreign(Arc<ForeignStage>),
}

/// Pre-allocated bus buffers and latency FIFOs for one sandboxed instance.
struct ForeignStage {
    processor: usize,
    chain: Arc<SandboxGainChain>,
    /// Active input buses in descriptor order.
    inputs: Vec<float_plugin_sandbox::SandboxBusBuffer>,
    /// Active output buses in descriptor order, as returned by the sandbox.
    outputs: Vec<float_plugin_sandbox::SandboxBusBuffer>,
    /// Outputs after the fixed-latency FIFO, aligned with the current block.
    aligned: Vec<float_plugin_sandbox::SandboxBusBuffer>,
    fifos: Vec<[crate::bus_stage::LatencyFifo; 2]>,
    fifo_delay: usize,
    recovery_fifo_pending: AtomicBool,
    committed_latency: AtomicU32,
    awaiting_fresh_ready: AtomicBool,
    discard_prior_receipt: AtomicBool,
    /// Main input of the previous call, used as a latency-aligned dry signal
    /// whenever the sandbox cannot supply that block.
    previous_left: Vec<AtomicU32>,
    previous_right: Vec<AtomicU32>,
    main_input: Option<usize>,
    main_output: Option<usize>,
    /// Frames of the current host callback already assembled in `inputs` but
    /// not yet published. A cross-process child needs one callback period per
    /// packet, so a loop wrap must not become a second submission.
    open_frames: AtomicUsize,
}

impl ForeignStage {
    /// Keeps the main input as the latency-aligned dry fallback for the next receipt.
    fn remember_dry(&self, frames: usize) {
        use crate::bus_stage::{load, store};
        for frame in 0..frames {
            let (left, right) = match self.main_input {
                Some(main) => {
                    let bus = &self.inputs[main];
                    let left = load(bus.left(), frame);
                    let right = if bus.channels() == 2 {
                        load(bus.right(), frame)
                    } else {
                        left
                    };
                    (left, right)
                }
                None => (0.0, 0.0),
            };
            store(&self.previous_left, frame, left);
            store(&self.previous_right, frame, right);
        }
    }

    /// Publishes the assembled callback quantum; its receipt is consumed at
    /// the start of the next callback.
    fn publish_quantum(&self, frames: usize) {
        let _ = self
            .chain
            .publish_bus_buffers_rt_block(frames, &self.inputs, &self.outputs);
        self.remember_dry(frames);
        self.abandon_quantum();
    }

    fn discard_bypassed_audio(&self) {
        for fifo in self.fifos.iter().flatten() {
            fifo.clear_after_gap(self.fifo_delay, self.fifo_delay);
        }
        self.discard_prior_receipt.store(true, Ordering::Relaxed);
    }

    /// Forgets an unpublished quantum after a refused or bypassed interval.
    fn abandon_quantum(&self) {
        self.open_frames.store(0, Ordering::Relaxed);
        self.chain.set_event_offset_base(0);
    }
}

/// Latency of a sandboxed processor in a graph handing it `block_frames` per call.
///
/// Sandboxes are prepared with the full transport capacity so a device buffer
/// change can re-publish the graph while keeping every live instance. Their
/// transport latency is the graph's latency FIFO, not the prepared capacity.
fn sandbox_latency(chain: &SandboxGainChain, block_frames: usize) -> u32 {
    chain
        .dynamic_latency_samples()
        .saturating_sub(chain.block_frames() as u32)
        .saturating_add(block_frames as u32)
}

/// Parameter events a VST3/AU sandbox block may receive from generated lane
/// points. The remainder of `MAX_BLOCK_PARAM_EVENTS` is kept for compile-time
/// initial values and direct parameter edits sharing the same block queue.
const NATIVE_AUTOMATION_EVENT_BUDGET: usize = float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS - 32;
/// Points per lane reserved for content-interval ends: a packet assembled from
/// up to three loop intervals adds one partial stride window and one anchor each.
const NATIVE_AUTOMATION_INTERVAL_RESERVE: usize = 6;
/// Active native lanes one VST3/AU instance may carry under Music. Each keeps at
/// least one stride point plus its interval anchors within the block budget.
const MAX_MUSIC_NATIVE_LANES_PER_INSTANCE: usize =
    NATIVE_AUTOMATION_EVENT_BUDGET / (NATIVE_AUTOMATION_INTERVAL_RESERVE + 1);
// The Music admission refusal names this limit literally.
const _: () = assert!(MAX_MUSIC_NATIVE_LANES_PER_INSTANCE == 32);

/// Frame stride between generated native points of one lane, given how many
/// lanes share its sandbox queue and the frames one packet can hold.
///
/// Lanes that fit keep one sample-accurate point per frame. Otherwise each
/// lane is decimated evenly so the whole instance stays within budget; the
/// renderer additionally emits every interval's final frame, so the plug-in
/// always reaches the block-end value.
fn native_automation_event_stride(lanes: usize, block_frames: usize) -> usize {
    if lanes == 0 || lanes.saturating_mul(block_frames) <= NATIVE_AUTOMATION_EVENT_BUDGET {
        return 1;
    }
    let points = (NATIVE_AUTOMATION_EVENT_BUDGET / lanes)
        .saturating_sub(NATIVE_AUTOMATION_INTERVAL_RESERVE)
        .max(1);
    block_frames.div_ceil(points).max(1)
}

/// Physical latency before `end`, including Music's fixed-latency dry paths.
fn chain_prefix_latency(track: &CompiledTrack, end: usize) -> u32 {
    track.processors[..end.min(track.processors.len())]
        .iter()
        .filter(|processor| !processor.is_bypassed() || processor.bypass_delay.is_some())
        .map(CompiledProcessor::latency_samples)
        .sum()
}

/// Legacy bypass latency not physically added inside the chain. Music supplies
/// it at each processor instead, including on Master and before downstream lanes.
fn bypassed_chain_latency(track: &CompiledTrack) -> u32 {
    track
        .processors
        .iter()
        .filter(|processor| processor.is_bypassed() && processor.bypass_delay.is_none())
        .map(CompiledProcessor::latency_samples)
        .sum()
}

fn build_staged_chain(
    processors: &[CompiledProcessor],
    block_frames: usize,
    pool: &BuiltinProcessorPool,
    retain_stream: bool,
) -> Option<StagedChain> {
    let first_foreign = processors.iter().position(|processor| {
        matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
    })?;
    let mut segments = Vec::new();
    let mut builtin_start = None;
    for (index, processor) in processors.iter().enumerate().skip(first_foreign) {
        match &processor.processor {
            CompiledProcessorKind::SandboxGain(chain) => {
                if let Some(start) = builtin_start.take() {
                    segments.push(StageSegment::BuiltIn { start, end: index });
                }
                // Retain streaming history only with the exact DSP, index and
                // quantum, under its existing shared graph state lease.
                let retained = pool
                    .foreign
                    .get(&processor.instance_id)
                    .and_then(|entry| entry.stage.as_ref())
                    .filter(|stage| {
                        retain_stream
                            && stage.processor == index
                            && stage.fifo_delay == block_frames
                            && stage.committed_latency.load(Ordering::Acquire)
                                == processor.latency_samples()
                            && Arc::ptr_eq(&stage.chain, chain)
                    });
                segments.push(StageSegment::Foreign(
                    retained.map(Arc::clone).unwrap_or_else(|| {
                        let adopted_child = pool
                            .foreign
                            .get(&processor.instance_id)
                            .is_some_and(|entry| Arc::ptr_eq(&entry.processor, chain));
                        Arc::new(ForeignStage::new(
                            index,
                            Arc::clone(chain),
                            block_frames,
                            adopted_child,
                        ))
                    }),
                ));
            }
            // Retained self-CLAP chains never share a track with sandboxes.
            CompiledProcessorKind::BuiltIn(_) | CompiledProcessorKind::Hosted { .. } => {
                builtin_start.get_or_insert(index);
            }
        }
    }
    if let Some(start) = builtin_start {
        segments.push(StageSegment::BuiltIn {
            start,
            end: processors.len(),
        });
    }
    Some(StagedChain {
        first_foreign,
        segments,
        plane_left: crate::bus_stage::atomic_channel(block_frames),
        plane_right: crate::bus_stage::atomic_channel(block_frames),
    })
}

/// Exact sample payload allocated by the staged foreign buses and their FIFOs.
/// The descriptor vectors and Arc/plugin-private memory are deliberately excluded.
fn staged_chain_payload_bytes(processors: &[CompiledProcessor], block_frames: usize) -> usize {
    let layouts = processors.iter().filter_map(|processor| {
        let CompiledProcessorKind::SandboxGain(chain) = &processor.processor else {
            return None;
        };
        let frames = block_frames.max(chain.block_frames());
        let input_channels = chain
            .input_bus_descriptors()
            .iter()
            .filter(|bus| bus.active)
            .map(|bus| bus.channels as usize)
            .sum::<usize>();
        let output_channels = chain
            .output_bus_descriptors()
            .iter()
            .filter(|bus| bus.active)
            .map(|bus| bus.channels as usize)
            .sum::<usize>();
        let output_buses = chain
            .output_bus_descriptors()
            .iter()
            .filter(|bus| bus.active)
            .count();
        Some((frames, input_channels, output_channels, output_buses))
    });
    staged_payload_bytes_for_layout(block_frames, layouts)
}

fn staged_payload_bytes_for_layout(
    block_frames: usize,
    layouts: impl IntoIterator<Item = (usize, usize, usize, usize)>,
) -> usize {
    let mut samples = block_frames.saturating_mul(2); // staged chain planes
    let delay_capacity = block_frames.saturating_mul(2).max(1);
    for (frames, input_channels, output_channels, output_buses) in layouts {
        samples = samples
            .saturating_add(input_channels.saturating_mul(frames))
            .saturating_add(output_channels.saturating_mul(frames).saturating_mul(2)) // output + aligned
            .saturating_add(frames.saturating_mul(2)) // previous main input
            .saturating_add(output_buses.saturating_mul(4).saturating_mul(delay_capacity));
    }
    checked_payload_product(samples, std::mem::size_of::<AtomicU32>())
}

/// Conservatively reserves all graph route delays and source taps before any are built.
fn preflight_route_payload(
    project: &Project,
    block_frames: usize,
) -> Result<usize, GraphCompileError> {
    let track_count = project
        .tracks()
        .iter()
        .filter(|track| {
            matches!(
                track.kind(),
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus | TrackKind::Master
            )
        })
        .count();
    let sends = project.mixer().sends().len().saturating_add(
        project
            .track_groups()
            .iter()
            .map(|group| group.members.len())
            .sum::<usize>(),
    );
    let one_delay = (crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES + 1)
        .saturating_mul(2 * std::mem::size_of::<AtomicU32>());
    let route_delays = sends.saturating_mul(one_delay);
    // RouteTap is allocated once per source of an actual plugin-port route,
    // never for an ordinary SEND or an otherwise unrouted project track.
    let route_tap_count = project
        .mixer()
        .sends()
        .iter()
        .filter(|route| route.source_output.is_some() || route.destination_input.is_some())
        .map(|route| route.source)
        .collect::<std::collections::HashSet<_>>()
        .len();
    let route_taps = route_tap_count.saturating_mul(
        MAX_HOSTED_BLOCK_FRAMES
            .saturating_mul(2)
            .saturating_mul(std::mem::size_of::<AtomicStereoSample>())
            .saturating_add(one_delay.saturating_mul(2)),
    );
    let reserved = route_delays.saturating_add(route_taps);
    let required =
        BufferPlan::minimum_payload_bytes(track_count, block_frames).saturating_add(reserved);
    if required > MAX_GRAPH_TRACK_SCRATCH_BYTES {
        return Err(GraphCompileError::BufferBudgetExceeded {
            required_bytes: required,
            budget_bytes: MAX_GRAPH_TRACK_SCRATCH_BYTES,
        });
    }
    Ok(reserved)
}

impl ForeignStage {
    fn new(
        processor: usize,
        chain: Arc<SandboxGainChain>,
        block_frames: usize,
        adopted_child: bool,
    ) -> Self {
        use float_plugin_sandbox::SandboxBusBuffer;
        let frames = block_frames.max(chain.block_frames());
        let delay = block_frames;
        let active_inputs = chain
            .input_bus_descriptors()
            .iter()
            .filter(|bus| bus.active)
            .collect::<Vec<_>>();
        let active_outputs = chain
            .output_bus_descriptors()
            .iter()
            .filter(|bus| bus.active)
            .collect::<Vec<_>>();
        let buffers = |buses: &[&float_plugin_sandbox::SandboxBusDescriptor]| {
            buses
                .iter()
                .map(|bus| SandboxBusBuffer::new(bus.index, bus.channels, frames))
                .collect::<Vec<_>>()
        };
        Self {
            processor,
            inputs: buffers(&active_inputs),
            outputs: buffers(&active_outputs),
            aligned: buffers(&active_outputs),
            fifos: active_outputs
                .iter()
                .map(|_| {
                    [
                        crate::bus_stage::LatencyFifo::new(delay),
                        crate::bus_stage::LatencyFifo::new(delay),
                    ]
                })
                .collect(),
            fifo_delay: delay,
            recovery_fifo_pending: AtomicBool::new(false),
            committed_latency: AtomicU32::new(sandbox_latency(&chain, block_frames)),
            awaiting_fresh_ready: AtomicBool::new(false),
            discard_prior_receipt: AtomicBool::new(adopted_child),
            previous_left: crate::bus_stage::atomic_channel(frames),
            previous_right: crate::bus_stage::atomic_channel(frames),
            main_input: active_inputs
                .iter()
                .position(|bus| bus.role == SandboxBusRole::Main),
            main_output: active_outputs
                .iter()
                .position(|bus| bus.role == SandboxBusRole::Main),
            open_frames: AtomicUsize::new(0),
            chain,
        }
    }
}

/// Undelayed frames of a route source track and the delays that align its output.
struct RouteTap {
    pre_fader: Vec<AtomicStereoSample>,
    post_fader: Vec<AtomicStereoSample>,
    pre_delay: crate::bus_stage::RouteDelay,
    post_delay: crate::bus_stage::RouteDelay,
}

impl RouteTap {
    fn new() -> Self {
        let frames = || {
            (0..MAX_HOSTED_BLOCK_FRAMES)
                .map(|_| AtomicStereoSample::default())
                .collect()
        };
        let max = crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES;
        Self {
            pre_fader: frames(),
            post_fader: frames(),
            pre_delay: crate::bus_stage::RouteDelay::new(max),
            post_delay: crate::bus_stage::RouteDelay::new(max),
        }
    }

    fn allocated_bytes(&self) -> usize {
        checked_payload_sum([
            checked_payload_product(
                self.pre_fader.len(),
                std::mem::size_of::<AtomicStereoSample>(),
            ),
            checked_payload_product(
                self.post_fader.len(),
                std::mem::size_of::<AtomicStereoSample>(),
            ),
            self.pre_delay.allocated_bytes(),
            self.post_delay.allocated_bytes(),
        ])
    }
}

/// Where a plug-in bus route reads its signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RouteSource {
    /// The source track's pre- or post-fader output.
    TrackOutput { pre_fader: bool },
    /// One aligned output bus of a staged sandbox.
    Stage {
        segment: usize,
        output: usize,
        processor: usize,
    },
}

/// Where a plug-in bus route delivers its signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RouteDestination {
    /// The destination bus track's own input.
    TrackInput,
    /// One input bus of a staged sandbox.
    Stage {
        segment: usize,
        input: usize,
        processor: usize,
    },
}

/// A send with at least one plug-in bus endpoint, resolved to buffer positions.
struct CompiledPortRoute {
    source_track: usize,
    source: RouteSource,
    destination_track: usize,
    destination: RouteDestination,
    gain: f32,
    enabled: bool,
    channel_mode: PluginBusChannelMode,
    delay: crate::bus_stage::RouteDelay,
    /// Set when the destination precedes the source in time and cannot be aligned.
    uncompensated: AtomicBool,
    /// Instance named by the warning emitted for this route.
    warning_instance: InstanceId,
    /// Index of the persisted send in `project.mixer().sends()`.
    send_index: usize,
}

/// Resolves sends with plug-in bus endpoints against the compiled stages.
///
/// A route whose instance was not instantiated, is not a sandboxed plug-in, or
/// names an inactive or absent bus is dropped with `plugin_bus_route_unavailable`
/// instead of failing the graph, so a degraded project keeps playing.
fn compile_port_routes(
    project: &Project,
    tracks: &[CompiledTrack],
    warnings: &mut Vec<GraphCompileWarning>,
) -> Vec<CompiledPortRoute> {
    let mut routes = Vec::new();
    for (send_index, send) in project
        .mixer()
        .sends()
        .iter()
        .enumerate()
        .filter(|(_, send)| send.source_output.is_some() || send.destination_input.is_some())
    {
        let warning_instance = send
            .source_output
            .as_ref()
            .or(send.destination_input.as_ref())
            .map(|port| port.instance)
            .expect("filtered to routes with a plug-in endpoint");
        let (Some(source_track), Some(destination_track)) = (
            tracks.iter().position(|track| track.id == send.source),
            tracks.iter().position(|track| track.id == send.destination),
        ) else {
            continue;
        };
        let routable_source = matches!(
            tracks[source_track].kind,
            TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
        );
        let routable_destination = match send.destination_input {
            Some(_) => matches!(
                tracks[destination_track].kind,
                TrackKind::Audio | TrackKind::Midi | TrackKind::Bus
            ),
            None => tracks[destination_track].kind == TrackKind::Bus,
        };
        let source = match &send.source_output {
            None => Some((
                RouteSource::TrackOutput {
                    pre_fader: send.pre_fader,
                },
                2,
            )),
            Some(port) => find_stage_bus(&tracks[source_track], port, false).map(
                |(segment, output, processor, channels)| {
                    (
                        RouteSource::Stage {
                            segment,
                            output,
                            processor,
                        },
                        channels,
                    )
                },
            ),
        };
        let destination = match &send.destination_input {
            None => Some((RouteDestination::TrackInput, 2)),
            Some(port) => find_stage_bus(&tracks[destination_track], port, true).map(
                |(segment, input, processor, channels)| {
                    (
                        RouteDestination::Stage {
                            segment,
                            input,
                            processor,
                        },
                        channels,
                    )
                },
            ),
        };
        let (
            true,
            true,
            Some((source, source_channels)),
            Some((destination, destination_channels)),
        ) = (routable_source, routable_destination, source, destination)
        else {
            warnings.push(GraphCompileWarning {
                code: "plugin_bus_route_unavailable",
                instance_id: warning_instance,
            });
            continue;
        };
        let Ok(channel_mode) = channel_mode_for(source_channels, destination_channels) else {
            warnings.push(GraphCompileWarning {
                code: "plugin_bus_route_unavailable",
                instance_id: warning_instance,
            });
            continue;
        };
        routes.push(CompiledPortRoute {
            source_track,
            source,
            destination_track,
            destination,
            gain: db_to_gain(send.gain.get()),
            enabled: send.enabled,
            channel_mode,
            delay: crate::bus_stage::RouteDelay::new(
                crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES,
            ),
            uncompensated: AtomicBool::new(false),
            warning_instance,
            send_index,
        });
    }
    routes
}

/// Finds `(segment, bus position, processor, channels)` for an active stage bus.
fn find_stage_bus(
    track: &CompiledTrack,
    port: &PluginBusPort,
    input: bool,
) -> Option<(usize, usize, usize, u32)> {
    let staged = track.staged.as_ref()?;
    staged
        .segments
        .iter()
        .enumerate()
        .find_map(|(segment, stage)| {
            let StageSegment::Foreign(stage) = stage else {
                return None;
            };
            if track.processors[stage.processor].instance_id != port.instance {
                return None;
            }
            let buses = if input { &stage.inputs } else { &stage.aligned };
            buses
                .iter()
                .position(|bus| bus.index() == port.bus)
                .map(|position| {
                    (
                        segment,
                        position,
                        stage.processor,
                        buses[position].channels(),
                    )
                })
        })
}

struct GraphIR {
    nodes: Vec<GraphIrNode>,
    edges: Vec<GraphIrEdge>,
    serial_order: Vec<usize>,
    prepared: PreparedPlanBundle,
}

/// Immutable structural and semantic preparation snapshot emitted with a compiled graph.
struct PreparedPlanBundle {
    generation: u64,
    nodes: Vec<(TrackId, TrackKind)>,
    edges: Vec<(usize, usize, Option<usize>)>,
    serial_order: Vec<usize>,
    track_count: usize,
    frames_per_track: usize,
    scratch_bytes: usize,
    scratch_plan: Vec<ScratchSlot>,
    port_routes: Vec<(
        usize,
        RouteSource,
        usize,
        RouteDestination,
        u32,
        bool,
        PluginBusChannelMode,
    )>,
    event_mapping: Vec<(Vec<InstanceId>, Vec<usize>, Vec<usize>)>,
    latency_signature: Vec<u32>,
    semantic: Option<PreparedSemanticState>,
    semantic_production: Option<SemanticProductionBundle>,
}

#[derive(Clone, Debug, PartialEq)]
struct PreparedSemanticState {
    parameter_revision: u64,
    tempo_map: TempoMap,
    meter_map: MeterMap,
    loop_region: float_core::LoopRegion,
    sample_rate: u32,
    tracks: Vec<PreparedTrackParameters>,
    sends: Vec<PreparedSendParameters>,
    processors: Vec<PreparedProcessorParameters>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreparedProcessorParameters {
    instance_id: InstanceId,
    bypassed: bool,
    previewed: bool,
    latency_samples: u32,
    raw_latency_samples: u32,
}

#[derive(Clone, Debug, PartialEq)]
struct PreparedTrackParameters {
    id: TrackId,
    gain_db_bits: u64,
    pan_bits: u64,
    mute: bool,
    audible_by_solo: bool,
    send_by_solo: bool,
    clips: Vec<PreparedClipParameters>,
    track_automation: Vec<(
        CompiledTrackParamKind,
        Vec<CompiledAutomationPoint>,
        u8,
        u64,
    )>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreparedClipParameters {
    musical_cycle: Option<(i64, i64)>,
    id: float_core::ClipId,
    timeline_start: i64,
    timeline_len: usize,
    source_start: usize,
    source_len: usize,
    gain_bits: u32,
    muted: bool,
    reversed: bool,
    looped: bool,
    loop_phase: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PreparedSendParameters {
    source: usize,
    destination: usize,
    gain_bits: u32,
    enabled: bool,
    pre_fader: bool,
}

impl PreparedSemanticState {
    fn capture(graph: &CompiledGraph) -> Self {
        Self {
            parameter_revision: graph.parameter_revision(),
            tempo_map: graph.tempo_map.clone(),
            meter_map: graph.meter_map.clone(),
            loop_region: graph.loop_region,
            sample_rate: graph.sample_rate,
            tracks: graph
                .tracks
                .iter()
                .map(|track| PreparedTrackParameters {
                    id: track.id,
                    gain_db_bits: track.gain_db_bits.load(Ordering::Acquire),
                    pan_bits: track.pan_bits.load(Ordering::Acquire),
                    mute: track.mute.load(Ordering::Acquire),
                    audible_by_solo: track.audible_by_solo.load(Ordering::Acquire),
                    send_by_solo: track.send_by_solo.load(Ordering::Acquire),
                    track_automation: track
                        .track_automation
                        .iter()
                        .map(|lane| {
                            (
                                lane.kind,
                                lane.values.points.clone(),
                                lane.values.write_state.load(Ordering::Acquire),
                                lane.values.manual_value.load(Ordering::Acquire),
                            )
                        })
                        .collect(),
                    clips: track
                        .clips
                        .iter()
                        .map(|clip| PreparedClipParameters {
                            musical_cycle: clip.musical_cycle,
                            id: clip.id,
                            timeline_start: clip.timeline_start,
                            timeline_len: clip.timeline_len,
                            source_start: clip.source_start,
                            source_len: clip.source_len,
                            gain_bits: clip.gain_bits.load(Ordering::Acquire),
                            muted: clip.muted.load(Ordering::Acquire),
                            reversed: clip.reversed.load(Ordering::Acquire),
                            looped: clip.looped,
                            loop_phase: clip.loop_phase,
                        })
                        .collect(),
                })
                .collect(),
            sends: graph
                .sends
                .iter()
                .map(|send| PreparedSendParameters {
                    source: send.source,
                    destination: send.destination,
                    gain_bits: send.gain.to_bits(),
                    enabled: send.enabled,
                    pre_fader: send.pre_fader,
                })
                .collect(),
            processors: graph
                .tracks
                .iter()
                .flat_map(|track| track.processors.iter())
                .map(|processor| PreparedProcessorParameters {
                    instance_id: processor.instance_id,
                    bypassed: processor.bypassed.load(Ordering::Acquire),
                    previewed: processor.previewed.load(Ordering::Acquire),
                    latency_samples: processor.latency_samples(),
                    raw_latency_samples: processor.raw_latency_samples(),
                })
                .collect(),
        }
    }
}

impl PreparedPlanBundle {
    fn validate_semantics(&self, graph: &CompiledGraph) -> Result<(), GraphCompileError> {
        if self.semantic.as_ref() != Some(&PreparedSemanticState::capture(graph)) {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        Ok(())
    }
}

/// One per-track audio scratch allocation and its serial schedule lifetime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ScratchSlot {
    track: TrackId,
    role: ScratchRole,
    frames: usize,
    channels: usize,
    writer_ordinal: usize,
    birth_ordinal: usize,
    last_read_ordinal: usize,
    physical_index: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScratchRole {
    PostFader,
    PreFader,
    SendOutput,
}

/// Budget for graph-owned audio payloads. Persistent delay and history state is
/// counted separately from per-block scratch and never participates in reuse.
#[derive(Clone, Debug, PartialEq, Eq)]
struct BufferPlan {
    frames_per_track: usize,
    bytes: usize,
    scratch_slots: Vec<ScratchSlot>,
    stage_payload_bytes: usize,
    persistent_payload_bytes: usize,
}

struct BufferPlanValidationView<'a> {
    tracks: &'a [CompiledTrack],
    sends: &'a [CompiledSend],
    routes: &'a [CompiledPortRoute],
    serial_order: &'a [usize],
    output: &'a [Vec<AtomicStereoSample>],
    pre_fader: &'a [Vec<AtomicStereoSample>],
    send_output: &'a [Vec<AtomicStereoSample>],
}

impl BufferPlan {
    fn minimum_payload_bytes(track_count: usize, frames_per_track: usize) -> usize {
        let one_delay = (crate::bus_stage::RouteDelay::MAX_DELAY_FRAMES + 1)
            .saturating_mul(2 * std::mem::size_of::<AtomicU32>());
        let delays = track_count.checked_mul(one_delay);
        let scratch = track_count
            .checked_mul(frames_per_track)
            .and_then(|n| n.checked_mul(3))
            .and_then(|n| n.checked_mul(std::mem::size_of::<AtomicStereoSample>()));
        let latency = track_count
            .checked_mul(4)
            .and_then(|n| n.checked_mul(std::mem::size_of::<AtomicU32>()));
        delays
            .and_then(|d| scratch.and_then(|s| d.checked_add(s)))
            .and_then(|n| latency.and_then(|l| n.checked_add(l)))
            .and_then(|n| n.checked_add(std::mem::size_of::<AtomicU64>()))
            .and_then(|n| n.checked_add(crate::transport_map::allocated_bytes()))
            .unwrap_or(usize::MAX)
    }

    fn preflight_minimum(
        track_count: usize,
        frames_per_track: usize,
    ) -> Result<(), GraphCompileError> {
        let required = Self::minimum_payload_bytes(track_count, frames_per_track);
        if required > MAX_GRAPH_TRACK_SCRATCH_BYTES {
            return Err(GraphCompileError::BufferBudgetExceeded {
                required_bytes: required,
                budget_bytes: MAX_GRAPH_TRACK_SCRATCH_BYTES,
            });
        }
        Ok(())
    }

    fn new(
        frames_per_track: usize,
        tracks: &[CompiledTrack],
        sends: &[CompiledSend],
        port_routes: &[CompiledPortRoute],
        serial_order: &[usize],
    ) -> Result<Self, GraphCompileError> {
        let track_count = tracks.len();
        let track_scratch_bytes = track_count
            .checked_mul(frames_per_track)
            .and_then(|samples| samples.checked_mul(3))
            .and_then(|samples| samples.checked_mul(std::mem::size_of::<AtomicStereoSample>()))
            .unwrap_or(usize::MAX);
        let stage_bytes = tracks
            .iter()
            .try_fold(0usize, |sum, track| {
                sum.checked_add(
                    track
                        .staged
                        .as_ref()
                        .map_or(0, StagedChain::allocated_bytes),
                )?
                .checked_add(
                    track
                        .hosted_input_scratch
                        .len()
                        .checked_mul(std::mem::size_of::<AtomicStereoSample>())?,
                )
            })
            .unwrap_or(usize::MAX);
        let delay_bytes = tracks
            .iter()
            .map(|track| track.main_output_delay.allocated_bytes())
            .chain(
                tracks
                    .iter()
                    .flat_map(|track| &track.processors)
                    .filter_map(|processor| processor.bypass_delay.as_ref())
                    .map(|delay| delay.allocated_bytes()),
            )
            .chain(sends.iter().map(|send| send.delay.allocated_bytes()))
            .chain(
                port_routes
                    .iter()
                    .map(|route| route.delay.allocated_bytes()),
            )
            .try_fold(0usize, usize::checked_add)
            .unwrap_or(usize::MAX);
        let route_tap_bytes = tracks
            .iter()
            .filter_map(|track| track.route_tap.as_ref())
            .map(RouteTap::allocated_bytes)
            .try_fold(0usize, usize::checked_add)
            .unwrap_or(usize::MAX);
        let latency_workspace_bytes = track_count
            .checked_mul(4)
            .and_then(|values| values.checked_mul(std::mem::size_of::<AtomicU32>()))
            .and_then(|bytes| bytes.checked_add(std::mem::size_of::<AtomicU64>()))
            .unwrap_or(usize::MAX);
        let persistent_payload_bytes = delay_bytes.saturating_add(route_tap_bytes);
        let bytes = checked_payload_sum([
            track_scratch_bytes,
            stage_bytes,
            persistent_payload_bytes,
            latency_workspace_bytes,
            crate::transport_map::allocated_bytes(),
        ]);
        if bytes > MAX_GRAPH_TRACK_SCRATCH_BYTES {
            return Err(GraphCompileError::BufferBudgetExceeded {
                required_bytes: bytes,
                budget_bytes: MAX_GRAPH_TRACK_SCRATCH_BYTES,
            });
        }
        let mut ordinal = serial_order
            .iter()
            .enumerate()
            .map(|(position, &track)| (track, position))
            .collect::<HashMap<_, _>>();
        let end = serial_order.len();
        for (index, track) in tracks.iter().enumerate() {
            if let std::collections::hash_map::Entry::Vacant(entry) = ordinal.entry(index) {
                if track.kind != TrackKind::Master {
                    return Err(GraphCompileError::PreparedContractMismatch);
                }
                entry.insert(end);
            }
        }
        let mut scratch_slots = Vec::with_capacity(track_count * 3);
        for (track_index, track) in tracks.iter().enumerate() {
            let writer = *ordinal
                .get(&track_index)
                .ok_or(GraphCompileError::PreparedContractMismatch)?;
            for role in [
                ScratchRole::PostFader,
                ScratchRole::PreFader,
                ScratchRole::SendOutput,
            ] {
                let mut last_read = if role == ScratchRole::PostFader {
                    end
                } else {
                    writer
                };
                for send in sends
                    .iter()
                    .filter(|send| send.enabled && send.source == track_index)
                {
                    let reads = *ordinal
                        .get(&send.destination)
                        .ok_or(GraphCompileError::PreparedContractMismatch)?;
                    if (role == ScratchRole::PreFader && send.pre_fader)
                        || (role == ScratchRole::SendOutput && !send.pre_fader)
                    {
                        last_read = last_read.max(reads);
                    }
                }
                for route in port_routes
                    .iter()
                    .filter(|route| route.enabled && route.source_track == track_index)
                {
                    if let RouteSource::TrackOutput { pre_fader } = route.source {
                        let reads = *ordinal
                            .get(&route.destination_track)
                            .ok_or(GraphCompileError::PreparedContractMismatch)?;
                        if (role == ScratchRole::PreFader && pre_fader)
                            || (role == ScratchRole::PostFader && !pre_fader)
                        {
                            last_read = last_read.max(reads);
                        }
                    }
                }
                let physical_index = scratch_slots.len();
                scratch_slots.push(ScratchSlot {
                    track: track.id,
                    role,
                    frames: frames_per_track,
                    channels: 2,
                    writer_ordinal: writer,
                    birth_ordinal: writer,
                    last_read_ordinal: last_read,
                    physical_index,
                });
            }
        }
        Ok(Self {
            frames_per_track,
            bytes,
            scratch_slots,
            stage_payload_bytes: stage_bytes,
            persistent_payload_bytes,
        })
    }

    fn validate(&self, view: &BufferPlanValidationView<'_>) -> Result<(), GraphCompileError> {
        let BufferPlanValidationView {
            tracks,
            sends,
            routes,
            serial_order,
            output,
            pre_fader: pre,
            send_output: send,
        } = *view;
        let rebuilt = Self::new(self.frames_per_track, tracks, sends, routes, serial_order)?;
        if rebuilt.bytes != self.bytes
            || rebuilt.scratch_slots != self.scratch_slots
            || rebuilt.stage_payload_bytes != self.stage_payload_bytes
            || rebuilt.persistent_payload_bytes != self.persistent_payload_bytes
        {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        let expected = tracks
            .len()
            .checked_mul(3)
            .ok_or(GraphCompileError::PreparedContractMismatch)?;
        if self.scratch_slots.len() != expected {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        let track_ids = tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let track_kinds = tracks.iter().map(|track| track.kind).collect::<Vec<_>>();
        validate_scratch_slot_records(
            &self.scratch_slots,
            &track_ids,
            &track_kinds,
            self.frames_per_track,
            serial_order,
        )?;
        let planes = [output, pre, send];
        for (index, slot) in self.scratch_slots.iter().enumerate() {
            if planes[index % 3]
                .get(index / 3)
                .is_none_or(|plane| plane.len() != slot.frames)
            {
                return Err(GraphCompileError::PreparedContractMismatch);
            }
        }
        Ok(())
    }
}

/// Preallocated workspace for the current serial latency plan.
struct LatencyPlan {
    output_lags: Vec<AtomicU32>,
    candidates: LatencyCandidates,
    last_failure: AtomicU64,
}

struct LatencyCandidates {
    input_lags: Vec<AtomicU32>,
    output_lags: Vec<AtomicU32>,
    chain_latencies: Vec<AtomicU32>,
}

impl LatencyPlan {
    fn new(track_count: usize) -> Self {
        Self {
            output_lags: (0..track_count).map(|_| AtomicU32::new(0)).collect(),
            candidates: LatencyCandidates {
                input_lags: (0..track_count).map(|_| AtomicU32::new(0)).collect(),
                output_lags: (0..track_count).map(|_| AtomicU32::new(0)).collect(),
                chain_latencies: (0..track_count).map(|_| AtomicU32::new(0)).collect(),
            },
            last_failure: AtomicU64::new(0),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GraphIrNode {
    track_id: TrackId,
    kind: TrackKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GraphIrEdge {
    source: usize,
    destination: usize,
    send_index: Option<usize>,
}

impl GraphIR {
    fn compile(
        generation: u64,
        tracks: &[CompiledTrack],
        sends: &[CompiledSend],
        port_routes: &[CompiledPortRoute],
        buffer_plan: &BufferPlan,
        expected_order: &[usize],
    ) -> Result<Self, GraphCompileError> {
        let nodes = tracks
            .iter()
            .map(|track| GraphIrNode {
                track_id: track.id,
                kind: track.kind,
            })
            .collect::<Vec<_>>();
        let mut edges = Vec::new();
        for (send_index, send) in sends.iter().enumerate().filter(|(_, send)| send.enabled) {
            edges.push(GraphIrEdge {
                source: send.source,
                destination: send.destination,
                send_index: Some(send_index),
            });
        }
        edges.extend(
            port_routes
                .iter()
                .filter(|route| route.enabled)
                .map(|route| GraphIrEdge {
                    source: route.source_track,
                    destination: route.destination_track,
                    send_index: None,
                }),
        );
        let kinds = nodes.iter().map(|node| node.kind).collect::<Vec<_>>();
        let graph_edges = edges
            .iter()
            .map(|edge| (edge.source, edge.destination))
            .collect::<Vec<_>>();
        let serial_order = crate::bus_stage::plan_track_order(&kinds, &graph_edges)?;
        if serial_order != expected_order {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        let prepared = PreparedPlanBundle {
            generation,
            nodes: nodes
                .iter()
                .map(|node| (node.track_id, node.kind))
                .collect(),
            edges: edges
                .iter()
                .map(|edge| (edge.source, edge.destination, edge.send_index))
                .collect(),
            serial_order: serial_order.clone(),
            track_count: tracks.len(),
            frames_per_track: buffer_plan.frames_per_track,
            scratch_bytes: buffer_plan.bytes,
            scratch_plan: buffer_plan.scratch_slots.clone(),
            port_routes: Vec::new(),
            event_mapping: Vec::new(),
            latency_signature: Vec::new(),
            semantic: None,
            semantic_production: None,
        };
        Ok(Self {
            nodes,
            edges,
            serial_order,
            prepared,
        })
    }

    fn validate(&self, graph: &CompiledGraph) -> Result<(), GraphCompileError> {
        let generation = graph.generation;
        let tracks = &graph.tracks;
        let sends = &graph.sends;
        let port_routes = &graph.port_routes;
        let block_frames = graph.block_frames;
        let buffer_plan = &graph.buffer_plan;
        let output = &graph.track_output_scratch;
        let pre_fader = &graph.track_pre_fader_scratch;
        let send_output = &graph.track_send_output_scratch;
        let prepared = &self.prepared;
        if generation != prepared.generation
            || tracks.len() != prepared.track_count
            || prepared.frames_per_track != block_frames
            || buffer_plan.frames_per_track != prepared.frames_per_track
            || buffer_plan.bytes != prepared.scratch_bytes
            || buffer_plan.scratch_slots != prepared.scratch_plan
            || output.len() != prepared.track_count
            || pre_fader.len() != prepared.track_count
            || send_output.len() != prepared.track_count
            || output
                .iter()
                .any(|plane| plane.len() != prepared.frames_per_track)
            || pre_fader
                .iter()
                .any(|plane| plane.len() != prepared.frames_per_track)
            || send_output
                .iter()
                .any(|plane| plane.len() != prepared.frames_per_track)
            || self.nodes.len() != prepared.nodes.len()
            || self
                .nodes
                .iter()
                .zip(&prepared.nodes)
                .any(|(node, &(id, kind))| node.track_id != id || node.kind != kind)
            || !self
                .edges
                .iter()
                .map(|edge| (edge.source, edge.destination, edge.send_index))
                .eq(prepared.edges.iter().copied())
            || self.serial_order != prepared.serial_order
        {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        let rebuilt = Self::compile(
            generation,
            tracks,
            sends,
            port_routes,
            buffer_plan,
            &self.serial_order,
        )?;
        if self.edges != rebuilt.edges
            || self.nodes != rebuilt.nodes
            || self.serial_order != rebuilt.serial_order
            || prepared.port_routes != port_route_signature(port_routes)
            || prepared.event_mapping != event_mapping_signature(tracks)
            || prepared.latency_signature != latency_signature(tracks, sends, port_routes)
        {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        Ok(())
    }

    fn capture_live_signatures(
        &mut self,
        tracks: &[CompiledTrack],
        sends: &[CompiledSend],
        port_routes: &[CompiledPortRoute],
        semantic: PreparedSemanticState,
        semantic_production: Option<SemanticProductionBundle>,
    ) {
        self.prepared.port_routes = port_route_signature(port_routes);
        self.prepared.event_mapping = event_mapping_signature(tracks);
        self.prepared.latency_signature = latency_signature(tracks, sends, port_routes);
        self.prepared.semantic = Some(semantic);
        self.prepared.semantic_production = semantic_production;
    }

    fn ordinary_send_edges(&self) -> impl Iterator<Item = (usize, usize, usize)> + '_ {
        self.edges.iter().filter_map(|edge| {
            edge.send_index
                .map(|send_index| (send_index, edge.source, edge.destination))
        })
    }
}

fn checked_payload_sum(parts: impl IntoIterator<Item = usize>) -> usize {
    parts
        .into_iter()
        .try_fold(0usize, usize::checked_add)
        .unwrap_or(usize::MAX)
}

fn checked_payload_product(left: usize, right: usize) -> usize {
    left.saturating_mul(right)
}

fn validate_scratch_slot_records(
    slots: &[ScratchSlot],
    tracks: &[TrackId],
    kinds: &[TrackKind],
    frames: usize,
    serial_order: &[usize],
) -> Result<(), GraphCompileError> {
    let expected = tracks
        .len()
        .checked_mul(3)
        .ok_or(GraphCompileError::PreparedContractMismatch)?;
    if slots.len() != expected || kinds.len() != tracks.len() {
        return Err(GraphCompileError::PreparedContractMismatch);
    }
    let mut ordinals = vec![serial_order.len(); tracks.len()];
    for (ordinal, &track) in serial_order.iter().enumerate() {
        let Some(entry) = ordinals.get_mut(track) else {
            return Err(GraphCompileError::PreparedContractMismatch);
        };
        if *entry != serial_order.len() {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        *entry = ordinal;
    }
    for (index, kind) in kinds.iter().enumerate() {
        if ordinals[index] == serial_order.len() && *kind != TrackKind::Master {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
    }
    let mut physical = Vec::with_capacity(slots.len());
    for (index, slot) in slots.iter().enumerate() {
        let track_index = index / 3;
        if track_index >= tracks.len()
            || slot.track != tracks[track_index]
            || slot.role
                != [
                    ScratchRole::PostFader,
                    ScratchRole::PreFader,
                    ScratchRole::SendOutput,
                ][index % 3]
            || slot.frames != frames
            || slot.channels != 2
            || slot.physical_index >= expected
            || slot.writer_ordinal != ordinals[track_index]
            || slot.birth_ordinal != slot.writer_ordinal
            || slot.last_read_ordinal < slot.birth_ordinal
            || slot.last_read_ordinal > tracks.len()
        {
            return Err(GraphCompileError::PreparedContractMismatch);
        }
        physical.push(slot.physical_index);
    }
    physical.sort_unstable();
    if physical.windows(2).any(|window| window[0] == window[1]) {
        return Err(GraphCompileError::PreparedContractMismatch);
    }
    Ok(())
}

fn port_route_signature(
    routes: &[CompiledPortRoute],
) -> Vec<(
    usize,
    RouteSource,
    usize,
    RouteDestination,
    u32,
    bool,
    PluginBusChannelMode,
)> {
    routes
        .iter()
        .map(|route| {
            (
                route.source_track,
                route.source,
                route.destination_track,
                route.destination,
                route.gain.to_bits(),
                route.enabled,
                route.channel_mode,
            )
        })
        .collect()
}

fn event_mapping_signature(
    tracks: &[CompiledTrack],
) -> Vec<(Vec<InstanceId>, Vec<usize>, Vec<usize>)> {
    tracks
        .iter()
        .map(|track| {
            (
                track
                    .processors
                    .iter()
                    .map(|processor| processor.instance_id)
                    .collect(),
                track.instrument_processors.clone(),
                track.external_midi_processors.clone(),
            )
        })
        .collect()
}

fn latency_signature(
    tracks: &[CompiledTrack],
    sends: &[CompiledSend],
    routes: &[CompiledPortRoute],
) -> Vec<u32> {
    let mut signature = Vec::with_capacity(tracks.len() * 4 + sends.len() + routes.len());
    for track in tracks {
        signature.push(track.input_lag.load(Ordering::Acquire));
        signature.push(track.chain_latency.load(Ordering::Acquire));
        signature.push(track.compensated_delay.load(Ordering::Acquire));
        signature.push(track.main_output_delay.delay());
    }
    signature.extend(sends.iter().map(|send| send.delay.delay()));
    signature.extend(routes.iter().map(|route| route.delay.delay()));
    signature
}

struct CompiledSend {
    source: usize,
    destination: usize,
    gain: f32,
    enabled: bool,
    pre_fader: bool,
    /// グループの暗黙の出力経路。送り元の直接出力と同じSolo判定に従う。
    group_output: bool,
    /// Edge-specific PDC from this source output to the destination input.
    delay: crate::bus_stage::RouteDelay,
}

#[derive(Default)]
struct AtomicStereoSample {
    left: AtomicU32,
    right: AtomicU32,
}

impl AtomicStereoSample {
    fn store(&self, left: f32, right: f32) {
        // This scratch is written and consumed by one render invocation. Atomics make the
        // shared compiled graph `Sync`; cross-thread worker publication uses a separate buffer.
        self.left.store(left.to_bits(), Ordering::Relaxed);
        self.right.store(right.to_bits(), Ordering::Relaxed);
    }

    fn load(&self) -> (f32, f32) {
        (
            f32::from_bits(self.left.load(Ordering::Relaxed)),
            f32::from_bits(self.right.load(Ordering::Relaxed)),
        )
    }
}

// Musical repeats cannot use modulo by the first pass's frame count. Resolve
// their absolute grid off-thread (including an already trimmed first pass).
// A seek needs only a binary search; no DSP, conversions or allocations in RT.
struct MusicalSpan {
    start: i64,
    phase: usize,
    fit_frames: usize,
    rendered: Option<Arc<Vec<f32>>>,
}

fn musical_span_at(spans: &[MusicalSpan], sample: i64) -> Option<(&MusicalSpan, usize)> {
    let index = spans
        .partition_point(|span| span.start <= sample)
        .checked_sub(1)?;
    let span = &spans[index];
    let elapsed = usize::try_from(sample - span.start).ok()?;
    Some((span, span.phase.saturating_add(elapsed)))
}

fn initial_tempo_frames(tempo: &TempoMap, ticks: i64) -> Result<i64, GraphCompileError> {
    use GraphCompileError::InvalidTimelineRange as Invalid;
    let initial =
        TempoMap::constant(tempo.sample_rate(), tempo.segments()[0].bpm()).map_err(|_| Invalid)?;
    let duration = BeatTick::new(ticks).map_err(|_| Invalid)?;
    Ok(initial.beat_to_sample(duration).get())
}

fn resolve_musical_loop(
    clip: &float_core::Clip,
    tempo: &TempoMap,
    period: i64,
    offset: i64,
    fit: bool,
) -> Result<Vec<MusicalSpan>, GraphCompileError> {
    use GraphCompileError::InvalidTimelineRange as Invalid;
    const MAX_SPANS: usize = 65_536;
    let origin = clip.placement.resolve_to_beat(tempo);
    let stop = clip.end_beat(tempo).map_err(|_| Invalid)?;
    // After a left trim and move, the first cycle may begin before beat zero.
    // Keep that hidden prefix as a duration, never as a timeline position.
    let phase = offset % period;
    let mut prefix = (phase - origin.get()).max(0);
    let mut pass = origin.checked_add(prefix - phase).map_err(|_| Invalid)?;
    // Native/fixed-rate playback advances in samples, even when the visible
    // part changes tempo. Extend only the initial tempo backwards for it.
    let native_phase = if !fit && prefix > 0 {
        usize::try_from(initial_tempo_frames(tempo, prefix)?).map_err(|_| Invalid)?
    } else {
        0
    };
    let mut spans = Vec::new();
    let first = tempo.segments().partition_point(|s| s.start_beat() <= pass);
    let mut changes = tempo.segments()[first..]
        .iter()
        .map(|s| s.start_beat())
        .peekable();
    let mut start_sample = if phase == 0 {
        clip.placement.resolve_to_sample(tempo).get()
    } else {
        tempo.beat_to_sample(pass).get()
    };
    while pass < stop {
        let end = pass.checked_add(period - prefix).map_err(|_| Invalid)?;
        let mut tick = pass;
        while tick < end {
            if spans.len() >= MAX_SPANS {
                return Err(Invalid);
            }
            let next = if fit {
                changes.next_if(|&change| change <= end).unwrap_or(end)
            } else {
                end
            };
            let next_sample = tempo.beat_to_sample(next).get();
            let frames = next_sample - start_sample;
            if frames <= 0 {
                return Err(Invalid);
            }
            // A tempo change inside the pass switches to the corresponding
            // phase of the full source rendered at the new local duration.
            let scale = |ticks: i64| {
                let width = i128::from(next.get() - tick.get());
                usize::try_from((i128::from(frames) * i128::from(ticks) + width / 2) / width)
                    .map_err(|_| Invalid)
            };
            spans.push(MusicalSpan {
                start: start_sample,
                phase: if fit {
                    scale(prefix + (tick.get() - pass.get()))?
                } else if prefix > 0 {
                    native_phase
                } else {
                    0
                },
                fit_frames: scale(period)?,
                rendered: None,
            });
            start_sample = next_sample;
            tick = next;
        }
        pass = end;
        prefix = 0;
    }
    Ok(spans)
}

struct CompiledClip {
    musical_spans: Vec<MusicalSpan>,
    musical_cycle: Option<(i64, i64)>,
    id: float_core::ClipId,
    timeline_start: i64,
    timeline_len: usize,
    render_end: i64,
    source_start: usize,
    source_len: usize,
    buffer: MediaBuffer,
    cursor: Option<MediaCursor>,
    precompiled: Option<Arc<Vec<f32>>>,
    channels: u16,
    gain_bits: AtomicU32,
    fade_in: Option<CompiledFade>,
    fade_out: Option<CompiledFade>,
    muted: std::sync::atomic::AtomicBool,
    reversed: std::sync::atomic::AtomicBool,
    looped: bool,
    loop_phase: usize,
}

struct CompiledMidiNote {
    clip_id: float_core::ClipId,
    start_sample: i64,
    end_sample: i64,
    key: u8,
    velocity: u8,
    channel: u8,
    frequency_hz: f64,
    muted: std::sync::atomic::AtomicBool,
}

struct CompiledMidiEvent {
    clip_id: float_core::ClipId,
    sample: i64,
    kind: MidiEventKind,
    channel: u8,
    muted: AtomicBool,
}

/// Index into an immutable sorted event list, owned by the graph's single RT
/// consumer. Atomics keep CompiledGraph Sync; these fields publish no payload.
/// A contiguous transport-map run needs one lower-bound search, then only a
/// cursor walk. Repeated samples, seeks, negative preroll and loop wraps rebase.
struct SampleEventCursor {
    previous: AtomicI64,
    end: std::sync::atomic::AtomicUsize,
}

impl SampleEventCursor {
    fn new() -> Self {
        Self {
            previous: AtomicI64::new(i64::MIN),
            end: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn range<T>(
        &self,
        sorted: &[T],
        sample: i64,
        mut sample_of: impl FnMut(&T) -> i64,
    ) -> std::ops::Range<usize> {
        let previous = self.previous.load(Ordering::Relaxed);
        let first = if previous != i64::MIN && previous.checked_add(1) == Some(sample) {
            self.end.load(Ordering::Relaxed)
        } else {
            sorted.partition_point(|item| sample_of(item) < sample)
        };
        let mut end = first;
        while end < sorted.len() && sample_of(&sorted[end]) == sample {
            end += 1;
        }
        self.end.store(end, Ordering::Relaxed);
        self.previous.store(sample, Ordering::Relaxed);
        first..end
    }
}

fn equal_sample_range_by<T>(
    sorted: &[T],
    sample: i64,
    mut sample_of: impl FnMut(&T) -> i64,
) -> std::ops::Range<usize> {
    let first = sorted.partition_point(|item| sample_of(item) < sample);
    let end = first + sorted[first..].partition_point(|item| sample_of(item) == sample);
    first..end
}

#[cfg(all(test, unix))]
#[path = "graph/au_preload_tests.rs"]
mod au_preload_tests;

#[cfg(test)]
#[path = "graph/solo_tests.rs"]
mod solo_tests;

#[cfg(test)]
#[path = "graph/hostblock_regression_tests.rs"]
mod hostblock_regression_tests;

#[cfg(test)]
#[path = "graph/midi_export_chase_tests.rs"]
mod midi_export_chase_tests;

#[cfg(test)]
mod midi_event_index_tests {
    use super::{CompiledMidiEvent, CompiledMidiNote, equal_sample_range_by};

    #[test]
    fn hostblock_cursor_matches_scalar_ranges_through_blocks_wrap_seek_and_segments() {
        let sorted = [
            -10,
            -1,
            0,
            0,
            3,
            7,
            7,
            127,
            128,
            255,
            256,
            257,
            900,
            i64::MAX,
        ];
        let cursor = super::SampleEventCursor::new();
        let sequences = [
            (-16..520).collect::<Vec<_>>(), // crosses 128/256 callback boundaries
            (0..300).map(|i| i % 7).collect(), // repeated loop shorter than a block
            vec![900, 901, 3, 4, 4, -10, -9, 127, 128, 255, 256, 0], // seeks/segment changes
            vec![i64::MIN, i64::MIN + 1, i64::MAX, i64::MIN],
        ];
        for sequence in sequences {
            for sample in sequence {
                assert_eq!(
                    cursor.range(&sorted, sample, |s| *s),
                    equal_sample_range_by(&sorted, sample, |s| *s),
                    "sample={sample}"
                );
            }
        }
        let empty = super::SampleEventCursor::new();
        assert_eq!(empty.range::<i64>(&[], 0, |s| *s), 0..0);
    }

    use float_core::MidiEventKind;
    use std::sync::atomic::AtomicBool;

    pub(super) fn note(start_sample: i64, end_sample: i64, key: u8) -> CompiledMidiNote {
        CompiledMidiNote {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
            start_sample,
            end_sample,
            key,
            velocity: 100,
            channel: 0,
            frequency_hz: 440.0,
            muted: AtomicBool::new(false),
        }
    }

    #[test]
    fn note_and_controller_event_ranges_keep_all_same_sample_events() {
        let notes = vec![
            note(2, 4, 60),
            note(5, 9, 62),
            note(5, 8, 64),
            note(6, 9, 67),
            note(10, 11, 65),
        ];
        let starts = equal_sample_range_by(&notes, 5, |note| note.start_sample);
        assert_eq!(
            notes[starts]
                .iter()
                .map(|note| note.key)
                .collect::<Vec<_>>(),
            [62, 64]
        );

        let mut end_indices = (0..notes.len()).collect::<Vec<_>>();
        end_indices.sort_by_key(|&index| (notes[index].end_sample, index));
        let ends = equal_sample_range_by(&end_indices, 9, |&index| notes[index].end_sample);
        assert_eq!(
            end_indices[ends]
                .iter()
                .map(|&index| notes[index].key)
                .collect::<Vec<_>>(),
            [62, 67]
        );

        let events = vec![
            CompiledMidiEvent {
                clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
                sample: 5,
                kind: MidiEventKind::PitchBend { value: 9_000 },
                channel: 0,
                muted: AtomicBool::new(false),
            },
            CompiledMidiEvent {
                clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
                sample: 5,
                kind: MidiEventKind::ControlChange {
                    controller: 1,
                    value: 64,
                },
                channel: 0,
                muted: AtomicBool::new(true),
            },
            CompiledMidiEvent {
                clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
                sample: 7,
                kind: MidiEventKind::ChannelPressure { value: 90 },
                channel: 0,
                muted: AtomicBool::new(false),
            },
        ];
        let same_sample = equal_sample_range_by(&events, 5, |event| event.sample);
        assert_eq!(same_sample.len(), 2);
        assert!(events[same_sample.start].event_at(5));
        assert!(!events[same_sample.start + 1].event_at(5));
    }

    #[test]
    fn event_sample_lookup_uses_binary_search_comparisons() {
        use std::cell::Cell;

        let samples = (0..100_000_i64).collect::<Vec<_>>();
        let comparisons = Cell::new(0);
        let range = equal_sample_range_by(&samples, 99_999, |sample| {
            comparisons.set(comparisons.get() + 1);
            *sample
        });
        assert_eq!(range, 99_999..100_000);
        assert!(comparisons.get() <= 40, "{} comparisons", comparisons.get());
    }
}

impl CompiledMidiEvent {
    fn event_at(&self, timeline_sample: i64) -> bool {
        !self.muted.load(Ordering::Acquire) && self.sample == timeline_sample
    }
}

impl Clone for CompiledMidiNote {
    fn clone(&self) -> Self {
        Self {
            clip_id: self.clip_id,
            start_sample: self.start_sample,
            end_sample: self.end_sample,
            key: self.key,
            velocity: self.velocity,
            channel: self.channel,
            frequency_hz: self.frequency_hz,
            muted: std::sync::atomic::AtomicBool::new(self.muted.load(Ordering::Acquire)),
        }
    }
}

impl CompiledMidiNote {
    fn active_at(&self, timeline_sample: i64) -> bool {
        !self.muted.load(Ordering::Acquire)
            && self.start_sample < timeline_sample
            && timeline_sample < self.end_sample
    }

    fn render_sample(
        &self,
        timeline_sample: i64,
        sample_rate: u32,
        left: &mut f32,
        right: &mut f32,
    ) {
        if self.muted.load(Ordering::Acquire) {
            return;
        }
        if timeline_sample < self.start_sample || timeline_sample >= self.end_sample {
            return;
        }
        let relative = timeline_sample.saturating_sub(self.start_sample);
        let duration = self.end_sample.saturating_sub(self.start_sample).max(1);
        let frequency = self.frequency_hz;
        let phase = std::f64::consts::TAU * frequency * (relative as f64 / f64::from(sample_rate));
        let attack = (relative as f32 / 64.0).clamp(0.0, 1.0);
        let release = ((duration - relative) as f32 / 64.0).clamp(0.0, 1.0);
        let envelope = attack.min(release);
        let amplitude = (f32::from(self.velocity) / 127.0) * MIDI_SYNTH_GAIN * envelope;
        let sample = (phase.sin() as f32) * amplitude;
        *left += sample;
        *right += sample;
    }
}

impl CompiledClip {
    fn render_sample(&self, timeline_sample: i64, offline: bool, left: &mut f32, right: &mut f32) {
        if timeline_sample >= self.render_end || self.muted.load(Ordering::Acquire) {
            return;
        }
        let relative = timeline_sample.saturating_sub(self.timeline_start);
        let Ok(relative) = usize::try_from(relative) else {
            return;
        };
        if relative >= self.timeline_len || self.source_len == 0 {
            return;
        }
        let (mut source_relative, source_len, precompiled) = if self.musical_cycle.is_some() {
            let Some((span, frame)) = musical_span_at(&self.musical_spans, timeline_sample) else {
                return;
            };
            if let Some(rendered) = &span.rendered {
                (frame, span.fit_frames, Some(rendered))
            } else {
                // Native and fixed-rate sources play once per musical pass;
                // a slower tempo leaves silence instead of an unscheduled repeat.
                (frame, self.source_len, self.precompiled.as_ref())
            }
        } else {
            let frame = if self.looped {
                relative.saturating_add(self.loop_phase) % self.source_len
            } else {
                relative
            };
            (frame, self.source_len, self.precompiled.as_ref())
        };
        if source_relative >= source_len {
            return;
        }
        if self.reversed.load(Ordering::Acquire) {
            source_relative = source_len - 1 - source_relative;
        }
        let Some(source_frame) = self.source_start.checked_add(source_relative) else {
            return;
        };
        let channels = usize::from(self.channels);
        let (source_left, source_right) = if let Some(precompiled) = precompiled {
            let source_left = precompiled[source_frame * channels];
            let source_right = if channels == 1 {
                source_left
            } else {
                precompiled[source_frame * channels + 1]
            };
            (source_left, source_right)
        } else if offline {
            // Offline rendering is not paced by the audio callback. Read from the complete
            // mapped proxy so a distant render range cannot outrun its asynchronous RT ring.
            let samples = self.buffer.samples();
            let sample_index = source_frame.saturating_mul(channels);
            let source_left = samples.get(sample_index).copied().unwrap_or(0.0);
            let source_right = if channels == 1 {
                source_left
            } else {
                samples
                    .get(sample_index.saturating_add(1))
                    .copied()
                    .unwrap_or(0.0)
            };
            (source_left, source_right)
        } else {
            let sample = |channel| {
                self.cursor.as_ref().map_or_else(
                    || self.buffer.sample_at(source_frame, channel),
                    |cursor| cursor.sample_at(source_frame, channel),
                )
            };
            let source_left = sample(0);
            let source_right = if channels == 1 {
                source_left
            } else {
                sample(1)
            };
            (source_left, source_right)
        };
        let fade = self.fade_gain(relative);
        let gain = f32::from_bits(self.gain_bits.load(Ordering::Acquire)) * fade;
        *left += apply_gain(source_left, gain);
        *right += apply_gain(source_right, gain);
    }

    fn fade_gain(&self, relative: usize) -> f32 {
        let mut gain = 1.0;
        if let Some(fade) = self.fade_in
            && fade.samples > 0
            && relative < fade.samples
        {
            gain *= fade.value(fade.edge_progress(relative));
        }
        if let Some(fade) = self.fade_out
            && fade.samples > 0
        {
            let remaining = self.timeline_len.saturating_sub(relative);
            if remaining <= fade.samples {
                gain *= fade.value(fade.edge_progress(remaining.saturating_sub(1)));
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
    fn edge_progress(self, edge_index: usize) -> f32 {
        if self.samples <= 1 {
            1.0
        } else {
            edge_index as f32 / self.samples.saturating_sub(1) as f32
        }
    }

    fn value(self, progress: f32) -> f32 {
        match self.curve {
            FadeCurve::Linear => progress,
            FadeCurve::EqualPower => (progress * std::f32::consts::FRAC_PI_2).sin(),
        }
    }
}

pub(crate) fn resolve_extent_samples(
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

fn compile_midi_notes(
    clip_id: float_core::ClipId,
    placement: ClipPlacement,
    midi: &float_core::MidiClipContent,
    muted: bool,
    tempo_map: &float_core::TempoMap,
    out: &mut Vec<CompiledMidiNote>,
) -> Result<(), GraphCompileError> {
    let clip_start_tick = placement.resolve_to_beat(tempo_map);
    for note in &midi.notes {
        let Some((start_tick, end_tick)) = midi
            .timeline_note(clip_start_tick, note)
            .map_err(|_| GraphCompileError::InvalidTimelineRange)?
        else {
            continue;
        };
        let start_sample = tempo_map.beat_to_sample(start_tick).get();
        let end_sample = tempo_map.beat_to_sample(end_tick).get();
        if end_sample > start_sample {
            out.push(CompiledMidiNote {
                clip_id,
                start_sample,
                end_sample,
                key: note.key,
                velocity: note.velocity,
                channel: note.channel.min(15),
                frequency_hz: 440.0_f64 * 2.0_f64.powf((f64::from(note.key) - 69.0) / 12.0),
                muted: std::sync::atomic::AtomicBool::new(muted),
            });
        }
    }
    out.sort_by_key(|note| (note.start_sample, note.key, note.end_sample));
    Ok(())
}

fn compile_midi_events(
    clip_id: float_core::ClipId,
    placement: ClipPlacement,
    midi: &float_core::MidiClipContent,
    muted: bool,
    tempo_map: &float_core::TempoMap,
    out: &mut Vec<CompiledMidiEvent>,
) -> Result<(), GraphCompileError> {
    let clip_start_tick = placement.resolve_to_beat(tempo_map);
    for event in &midi.events {
        let tick = midi
            .timeline_tick(clip_start_tick, event.at)
            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
        out.push(CompiledMidiEvent {
            clip_id,
            sample: tempo_map.beat_to_sample(tick).get(),
            kind: event.kind,
            channel: event.channel.min(15),
            muted: AtomicBool::new(muted),
        });
    }
    out.sort_by_key(|event| event.sample);
    Ok(())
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

/// Whether this exact backend and ID select the retained, in-process fixture.
pub(crate) fn is_retained_self_clap(id: &float_core::PluginId) -> bool {
    id.backend == float_core::PluginBackendKind::Clap && clap_plugin_is_hosted(&id.id)
}

/// Only these two IDs are hosted in the parent.
pub(crate) fn clap_plugin_is_hosted(descriptor_id: &str) -> bool {
    HostedProcessorKind::from_plugin_id(descriptor_id).is_some()
}

pub(crate) fn self_clap_binary_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("FLOAT_SELF_CLAP_PATH").map(PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let file_name = format!(
        "{}float_self_clap{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let executable_sibling = std::env::current_exe().ok().map(|mut path| {
        while path
            .file_name()
            .is_some_and(|name| name != "debug" && name != "release")
        {
            path.pop();
        }
        path.join(&file_name)
    });
    [
        executable_sibling,
        Some(PathBuf::from("dist/FloatDSP.clap")),
        Some(PathBuf::from("target/debug").join(&file_name)),
        Some(PathBuf::from("target/release").join(&file_name)),
    ]
    .into_iter()
    .flatten()
    .find(|path| path.is_file())
}

#[cfg(test)]
mod hosted_clap_process_failure_tests {
    use super::*;
    use float_core::{
        AudioClipContent, Clip, ClipFades, ClipId, Db, EffectInstance, MediaAsset,
        MediaStorageMode, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta,
        TimeSignature, Track, TrackMixState,
    };

    const SAMPLE_RATE: u32 = 48_000;
    const BLOCK_FRAMES: usize = 128;

    pub(super) fn hosted_graph(on_master: bool) -> (CompiledGraph, InstanceId) {
        assert!(
            self_clap_binary_path().is_some(),
            "set FLOAT_SELF_CLAP_PATH to the built selfCLAP fixture"
        );
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x71_001));
        let source_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x71_002));
        let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x71_003));
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(if on_master {
            0x71_005
        } else {
            0x71_004
        }));
        let effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Clap,
                id: "dev.floatdaw.self-eq".into(),
            },
            "selfCLAP regression",
            0,
        );
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0x71_006)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(BLOCK_FRAMES as i64).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(
                    media_id,
                    SampleTime::ZERO,
                    BLOCK_FRAMES as i64,
                    StretchMode::None,
                )
                .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let source = Track::from_parts(
            source_id,
            TrackKind::Audio,
            "Source",
            vec![clip],
            if on_master {
                Vec::new()
            } else {
                vec![effect.clone()]
            },
            Vec::new(),
            TrackMixState::default(),
        );
        let master = Track::from_parts(
            master_id,
            TrackKind::Master,
            "Master",
            Vec::new(),
            if on_master { vec![effect] } else { Vec::new() },
            Vec::new(),
            TrackMixState::default(),
        );
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x71_007)),
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![source, master],
            MixerState::with_sends(Some(master_id), Vec::new()),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/self-clap-regression.wav",
                "self-clap-regression",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(
                Arc::<[f32]>::from(vec![0.25_f32; BLOCK_FRAMES]),
                1,
                SAMPLE_RATE,
            )
            .unwrap(),
        )]);
        let graph = GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();
        assert!(
            graph.tracks.iter().any(|track| {
                track
                    .processors
                    .iter()
                    .any(|processor| processor.instance_id == instance)
                    && track.hosted_chain.is_some()
            }),
            "selfCLAP fixture must compile as a hosted chain"
        );
        (graph, instance)
    }

    fn assert_real_clap_failure(on_master: bool) {
        let (graph, instance) = hosted_graph(on_master);
        let mut output = vec![0.0; BLOCK_FRAMES * 2];
        graph.start_processing();
        graph
            .render_offline_block_checked(0, &mut output)
            .expect("started selfCLAP should render successfully");
        assert!(output.iter().any(|sample| sample.abs() > 1.0e-6));

        graph.stop_processing();
        output.fill(0.75);
        assert_eq!(
            graph.render_offline_block_checked(0, &mut output),
            Err(GraphRenderFailure::Processor(instance))
        );
        assert!(output.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    #[ignore = "requires a built selfCLAP fixture; set FLOAT_SELF_CLAP_PATH"]
    fn stopped_hosted_audio_track_fails_checked_render_and_clears_stale_audio() {
        assert_real_clap_failure(false);
    }

    #[test]
    #[ignore = "requires a built selfCLAP fixture; set FLOAT_SELF_CLAP_PATH"]
    fn stopped_hosted_master_fails_checked_render_and_clears_stale_audio() {
        assert_real_clap_failure(true);
    }
}

#[cfg(test)]
mod automation_tests {
    use super::*;

    #[test]
    fn transport_meter_position_respects_eighth_and_quarter_note_denominators() {
        let six_eighths = TimeSignature::new(6, 8).unwrap();
        let seven_quarters = TimeSignature::new(7, 4).unwrap();
        let map = MeterMap::new(vec![
            float_core::MeterSegment::new(BeatTick::ZERO, six_eighths).unwrap(),
            float_core::MeterSegment::new(
                BeatTick::new(6 * TICKS_PER_QUARTER).unwrap(),
                seven_quarters,
            )
            .unwrap(),
        ])
        .unwrap();

        let (signature, bar) =
            meter_position(&map, BeatTick::new(5 * TICKS_PER_QUARTER / 2).unwrap());
        assert_eq!(signature, six_eighths);
        assert_eq!(bar, 0);

        let (signature, bar) = meter_position(&map, BeatTick::new(12 * TICKS_PER_QUARTER).unwrap());
        assert_eq!(signature, seven_quarters);
        assert_eq!(bar, 6 * TICKS_PER_QUARTER);

        let (signature, bar) = meter_position(&map, BeatTick::new(14 * TICKS_PER_QUARTER).unwrap());
        assert_eq!(signature, seven_quarters);
        assert_eq!(bar, 13 * TICKS_PER_QUARTER);
    }

    fn values(curve: CurveShape) -> CompiledAutomationValues {
        CompiledAutomationValues::new(vec![
            CompiledAutomationPoint {
                sample: 0,
                value: 0.0,
                curve,
            },
            CompiledAutomationPoint {
                sample: 10,
                value: 1.0,
                curve: CurveShape::Linear,
            },
        ])
    }

    #[test]
    fn unchanged_foreign_processor_survives_graph_retirement_and_failed_preview() {
        use float_core::{
            EffectInstance, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta,
            TimeSignature, Track, TrackMixState,
        };
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "foreign",
            0,
        );
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::new_v4()),
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends::NONE);
        let first = compiler
            .compile(&project, &PlaybackMedia::new(), 0)
            .unwrap();
        let old = first.native_plugin_editor(instance).unwrap();
        let pool = first.builtin_processor_pool(&project).without_builtins();
        let second = compiler
            .compile_reusing(&project, &PlaybackMedia::new(), 1, &pool)
            .unwrap();
        let retained = second.native_plugin_editor(instance).unwrap();
        assert!(old.same_processor(&retained));
        drop(pool);
        drop(first);
        assert_eq!(second.plugin_health()[0].health, PluginHealth::Available);
        let preview = compiler
            .compile(&project, &PlaybackMedia::new(), 2)
            .unwrap();
        assert!(!retained.same_processor(&preview.native_plugin_editor(instance).unwrap()));
        drop(preview);
        assert_eq!(second.plugin_health()[0].health, PluginHealth::Available);
    }

    #[test]
    fn foreign_processor_reuse_is_independent_of_mutable_effect_parameters() {
        use float_core::{
            AutomationLane, AutomationLaneId, AutomationTarget, AutomationTimebase, EffectInstance,
            MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta, TimeSignature, Track,
            TrackKind, TrackMixState,
        };
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x991));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x992));
        let mut effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "foreign",
            0,
        );
        effect.set_param("gain".into(), 0.25);
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![effect.clone()],
            Vec::new(),
            TrackMixState::default(),
        );
        let sample_rate = 48_000;
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x993)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project =
            Project::new(meta.clone(), vec![track], MixerState::default(), Vec::new()).unwrap();
        effect.set_param("gain".into(), 0.5);
        let changed_track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![effect],
            vec![AutomationLane::new(
                AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0x994)),
                AutomationTarget::Plugin {
                    instance_id: instance,
                    stable_slot_id: "foreign".into(),
                    plugin_id: PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: "dev.floatdaw.sandbox-gain-test".into(),
                    },
                    param_id: "gain".into(),
                },
                AutomationTimebase::Musical,
            )],
            TrackMixState::default(),
        );
        let changed_project =
            Project::new(meta, vec![changed_track], MixerState::default(), Vec::new()).unwrap();

        let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends::NONE);
        let first = compiler
            .compile(&project, &PlaybackMedia::new(), 0)
            .unwrap();
        let original = first.native_plugin_editor(instance).unwrap();
        let pool = first.builtin_processor_pool(&project).without_builtins();
        let strict_compile = compiler
            .compile_reusing(&changed_project, &PlaybackMedia::new(), 1, &pool)
            .unwrap();
        assert!(!original.same_processor(&strict_compile.native_plugin_editor(instance).unwrap()));
        drop(strict_compile);
        let second = compiler
            .compile_reusing(
                &changed_project,
                &PlaybackMedia::new(),
                2,
                &pool.with_foreign_mutable_updates(),
            )
            .unwrap();

        assert!(original.same_processor(&second.native_plugin_editor(instance).unwrap()));
    }

    #[test]
    fn automation_value_provenance_follows_write_state_transitions() {
        let lane = CompiledAutomationValues::new(vec![CompiledAutomationPoint {
            sample: 0,
            value: 0.25,
            curve: CurveShape::Hold,
        }]);
        use AutomationValueOrigin::{Generated, Manual};
        assert_eq!(lane.rendered_value_with_origin(17), Some((0.25, Generated)));
        for (write, value, expected) in [
            (AutomationWrite::Touch, 0.75, (0.75, Manual)),
            (AutomationWrite::TouchEnd, 0.0, (0.25, Generated)),
            (AutomationWrite::Latch, 0.5, (0.5, Manual)),
            (AutomationWrite::LatchEnd, 0.0, (0.5, Manual)),
            (AutomationWrite::Resume, 0.0, (0.25, Generated)),
            (AutomationWrite::Suspend, 0.6, (0.6, Manual)),
            (AutomationWrite::Commit, 0.0, (0.6, Manual)),
            (AutomationWrite::Resume, 0.0, (0.25, Generated)),
        ] {
            lane.apply_write(write, value);
            assert_eq!(
                lane.rendered_value_with_origin(17),
                Some(expected),
                "{write:?}"
            );
            assert_eq!(
                lane.rendered_value(17),
                Some(expected.0),
                "built-in value semantics"
            );
        }
        lane.write_state.store(255, Ordering::Release);
        assert_eq!(lane.rendered_value_with_origin(17), None);
    }

    #[test]
    fn automation_value_at_applies_linear_hold_and_bezier_shapes() {
        let linear = values(CurveShape::Linear);
        assert_eq!(linear.value_at(0), Some(0.0));
        assert_eq!(linear.value_at(5), Some(0.5));
        assert_eq!(linear.value_at(10), Some(1.0));

        let hold = values(CurveShape::Hold);
        assert_eq!(hold.value_at(9), Some(0.0));
        assert_eq!(hold.value_at(10), Some(1.0));

        let ease_in = values(CurveShape::Bezier { tension: 1.0 });
        let ease_out = values(CurveShape::Bezier { tension: -1.0 });
        assert!(ease_in.value_at(5).unwrap() < 0.5);
        assert!(ease_out.value_at(5).unwrap() > 0.5);
    }

    #[test]
    fn cubic_ease_is_finite_monotonic_and_preserves_endpoints() {
        for tension in [-1.0, -0.5, 0.0, 0.5, 1.0, f64::NAN] {
            assert_eq!(cubic_ease(0.0, tension), 0.0);
            assert_eq!(cubic_ease(1.0, tension), 1.0);
            let mut previous = 0.0;
            for step in 1..=100 {
                let value = cubic_ease(f64::from(step) / 100.0, tension);
                assert!(value.is_finite());
                assert!(value >= previous);
                previous = value;
            }
        }
    }

    fn compiled_event(sample: i64, kind: MidiEventKind) -> CompiledMidiEvent {
        CompiledMidiEvent {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
            sample,
            kind,
            channel: 0,
            muted: AtomicBool::new(false),
        }
    }

    #[test]
    fn controller_chase_replays_latest_pitch_bend_cc_and_pressure_at_discontinuities() {
        let events = vec![
            compiled_event(10, MidiEventKind::PitchBend { value: 9_000 }),
            compiled_event(
                20,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 10,
                },
            ),
            compiled_event(
                30,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ),
            compiled_event(40, MidiEventKind::ChannelPressure { value: 70 }),
            compiled_event(
                80,
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 100,
                },
            ),
            compiled_event(90, MidiEventKind::PitchBend { value: 12_000 }),
            compiled_event(
                100,
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
            ),
        ];
        let mut seek = Vec::new();
        for_each_controller_chase(&events, 100, |_, kind| seek.push(kind));
        assert_eq!(
            seek,
            vec![
                MidiEventKind::PitchBend { value: 8_192 },
                MidiEventKind::PitchBend { value: 12_000 },
                MidiEventKind::ChannelPressure { value: 0 },
                MidiEventKind::ChannelPressure { value: 70 },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 0,
                },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 100,
                },
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
            ]
        );

        let mut loop_wrap = Vec::new();
        for_each_controller_chase(&events, 25, |_, kind| loop_wrap.push(kind));
        assert_eq!(
            loop_wrap,
            vec![
                MidiEventKind::PitchBend { value: 8_192 },
                MidiEventKind::PitchBend { value: 9_000 },
                MidiEventKind::ChannelPressure { value: 0 },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 0,
                },
                MidiEventKind::ControlChange {
                    controller: 1,
                    value: 10,
                },
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 0,
                },
            ]
        );
    }

    #[test]
    fn controller_chase_keeps_channel_state_and_program_change_independent() {
        let mut channel_one = compiled_event(12, MidiEventKind::ProgramChange { program: 7 });
        channel_one.channel = 1;
        let events = vec![channel_one];
        let mut chased = Vec::new();
        for_each_controller_chase(&events, 20, |channel, kind| chased.push((channel, kind)));
        assert!(chased.contains(&(1, MidiEventKind::ProgramChange { program: 7 })));
        assert!(chased.contains(&(0, MidiEventKind::PitchBend { value: 8_192 })));
        assert!(chased.contains(&(1, MidiEventKind::PitchBend { value: 8_192 })));
    }

    #[test]
    fn external_midi_encoding_uses_standard_pitch_bend_cc_and_pressure_messages() {
        assert_eq!(
            midi_event_bytes(MidiEventKind::PitchBend { value: 0x2345 }, 0),
            [0xE0, 0x45, 0x46]
        );
        assert_eq!(
            midi_event_bytes(
                MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
                0
            ),
            [0xB0, 64, 127]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::ChannelPressure { value: 99 }, 0),
            [0xD0, 99, 0]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::ProgramChange { program: 5 }, 9),
            [0xC9, 5, 0]
        );
        assert_eq!(
            midi_event_bytes(MidiEventKind::PitchBend { value: 8_192 }, 16),
            [0xEF, 0, 64]
        );
    }
}

#[cfg(test)]
mod stop_release_queue_tests {
    use super::*;
    use float_core::{
        EffectInstance, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta,
        TimeSignature, Track, TrackMixState,
    };

    fn external_midi_project(track_name: &str) -> Project {
        let sample_rate = 48_000;
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x5_700));
        let effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "midi-test",
            0,
        );
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x5_701)),
            TrackKind::Midi,
            track_name,
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x5_702)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    pub(super) fn external_midi_graph() -> CompiledGraph {
        let project = external_midi_project("MIDI test");
        let mut graph = GraphCompiler::new()
            .with_disabled_backends(DisabledPluginBackends::NONE)
            .compile(&project, &PlaybackMedia::new(), 1)
            .unwrap();
        // The gain fixture is used as a synthetic MIDI queue for ledger tests.
        let track = &mut graph.tracks[0];
        let sandbox_index = track
            .processors
            .iter()
            .position(|processor| {
                matches!(&processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture needs a sandbox effect");
        track.external_midi_processors = vec![sandbox_index];
        track.live_reset_controls = (0..track.external_midi_processors.len())
            .map(|_| AtomicU8::new(0))
            .collect();
        graph
    }

    #[test]
    fn external_midi_fixture_targets_its_sandbox_processor() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        assert_eq!(track.external_midi_processors.len(), 1);
        assert_eq!(track.live_reset_controls.len(), 1);
        let index = track.external_midi_processors[0];
        assert!(matches!(
            &track.processors[index].processor,
            CompiledProcessorKind::SandboxGain(_)
        ));
    }

    #[test]
    fn non_midi_sandbox_effect_is_excluded_from_track_event_routing() {
        let mut graph = external_midi_graph();
        let track = &mut graph.tracks[0];
        let index = track
            .processors
            .iter()
            .position(|processor| {
                matches!(&processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture needs a sandbox effect");
        track.processors[index].processor =
            CompiledProcessorKind::SandboxGain(Arc::new(SandboxGainChain::local_fallback(0)));
        assert!(!external_midi_processor_indices(&track.processors).contains(&index));
    }

    fn stateful_limiter_graph() -> CompiledGraph {
        let sample_rate = 48_000;
        let mut effect = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0x5_710)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.limiter".into(),
            },
            "stateful block adapter limiter",
            0,
        );
        effect.set_param("lookahead_ms".into(), 1.0);
        effect.set_param("ceiling_db".into(), -9.0);
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x5_711)),
            TrackKind::Audio,
            "Limiter test",
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x5_712)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        GraphCompiler::new()
            .with_disabled_backends(DisabledPluginBackends::NONE)
            .compile(&project, &PlaybackMedia::new(), 1)
            .unwrap()
    }

    fn limiter_processor(graph: &CompiledGraph) -> &CompiledProcessor {
        graph.tracks[0]
            .processors
            .iter()
            .find(|processor| processor.plugin_id == "float.limiter")
            .expect("fixture has a built-in limiter")
    }

    fn scheduled_limiter_context(processor: &CompiledProcessor, position: usize) {
        let ceiling = if position % 97 < 43 { -18.0 } else { -6.0 };
        assert!(processor.set_parameter_rt(None, "ceiling_db", ceiling, 0));
        if let CompiledProcessorKind::BuiltIn(dsp) = &processor.processor {
            dsp.set_tempo(83.0 + (position % 7) as f64 * 11.0);
        }
    }

    #[test]
    fn render_audit_reports_missing_plugin_and_unknown_foreign_coverage() {
        let project = external_midi_project("MIDI audit");
        let missing = GraphCompiler::new()
            .with_disabled_backends(DisabledPluginBackends::ALL)
            .compile(&project, &PlaybackMedia::new(), 1)
            .unwrap();
        let snapshot = missing.render_audit();
        assert_eq!(snapshot.missing_plugins, 1);
        assert_eq!(snapshot.plugin_fallback_blocks, None);
        assert_eq!(snapshot.dropped_events, None);

        let foreign = external_midi_graph().render_audit();
        assert_eq!(foreign.nonfinite_samples_before_sanitization, None);
        assert_eq!(foreign.plugin_fallback_blocks, None);
        assert_eq!(foreign.dropped_events, None);
    }

    // Build the staged path without host discovery: the local gain tenant mirrors
    // audio, and its input ring records the same MIDI and parameter packets.
    fn local_bypass_graph() -> (CompiledGraph, Arc<SandboxGainChain>) {
        install_bypass_stage(builtin_midi_graph())
    }

    fn install_bypass_stage(mut graph: CompiledGraph) -> (CompiledGraph, Arc<SandboxGainChain>) {
        let mut chain = SandboxGainChain::local_fallback(0);
        if graph.semantic_bundle.is_some() {
            chain.fixed_quantum_for_test();
        }
        let chain = Arc::new(chain);
        let track = &mut graph.tracks[0];
        track.instrument_processors.clear();
        track.external_midi_processors = vec![0];
        track.live_reset_controls = Box::new([AtomicU8::new(0)]);
        track.processors[0].processor = CompiledProcessorKind::SandboxGain(Arc::clone(&chain));
        track.processors[0].bypass_delay = None;
        track.processors[0].set_bypassed(true);
        track.processors[0]
            .latency_samples
            .store(graph.block_frames as u32, Ordering::Relaxed);
        track.staged = build_staged_chain(
            &track.processors,
            graph.block_frames,
            &BuiltinProcessorPool::default(),
            false,
        );
        (graph, chain)
    }

    fn render_bypass_block(graph: &CompiledGraph, start: u64, playing: bool) -> [f32; 256] {
        render_bypass_samples(graph, start, playing)
    }

    fn render_bypass_samples<const N: usize>(
        graph: &CompiledGraph,
        start: u64,
        playing: bool,
    ) -> [f32; N] {
        let (_, mut receiver) = crate::event::event_queue(1);
        let mut output = [0.0; N];
        graph.render_block(
            start,
            &mut output,
            &mut receiver,
            TransportRenderContext {
                playing,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 0,
                transport_epoch: 0,
            },
        );
        output
    }

    #[test]
    fn bypass_without_dry_delay_settles_controls_before_capture() {
        let (graph, chain) = local_bypass_graph();
        let track = &graph.tracks[0];
        let processor = &track.processors[track.external_midi_processors[0]];
        assert!(processor.bypass_delay.is_none());
        graph.set_timeline_idle(true);
        let event = SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 0.75,
        };
        assert!(chain.push_parameter_event(event));
        assert!(
            chain
                .editor_capture_token_before(std::time::Instant::now())
                .is_none()
        );
        render_bypass_block(&graph, 0, false);
        let capture = graph.capture_external_plugin_states();
        assert!(capture.failed_instances.is_empty());
        assert_eq!(capture.states[0].0, processor.instance_id);
        assert_eq!(chain.published_parameter_events_for_test(), [event]);
        assert!(
            chain
                .published_midi_events_for_test()
                .1
                .iter()
                .any(|event| event.data == [0xb0, 101, 0])
        );
    }

    #[test]
    fn bypass_offline_only_processes_stages_with_a_dry_delay() {
        for delayed in [false, true] {
            let (mut graph, chain) = local_bypass_graph();
            let track = &mut graph.tracks[0];
            let processor = &mut track.processors[track.external_midi_processors[0]];
            processor.set_bypassed(true);
            if delayed {
                processor.bypass_delay = Some(Arc::new(crate::bus_stage::RouteDelay::new(128)));
            }
            let before = chain.input_submission_sequence_for_test();
            graph.render_offline_block(0, &mut [0.0; 256]);
            assert_eq!(chain.input_submission_sequence_for_test() > before, delayed);
        }
    }

    #[test]
    fn bypass_sends_only_blocks_with_staged_controls() {
        let (graph, chain) = local_bypass_graph();
        graph.set_timeline_idle(true);
        render_bypass_block(&graph, 0, false); // initial pitch-bend range
        assert_eq!(chain.input_submission_sequence_for_test(), 1);
        for _ in 0..8 {
            render_bypass_block(&graph, 0, false);
        }
        assert_eq!(chain.input_submission_sequence_for_test(), 1);
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 0.5
        }));
        render_bypass_block(&graph, 0, false);
        assert_eq!(chain.input_submission_sequence_for_test(), 2);
        render_bypass_block(&graph, 0, false);
        assert_eq!(chain.input_submission_sequence_for_test(), 2);
        assert!(!chain.has_input_gap());
        assert!(
            graph
                .capture_external_plugin_states()
                .failed_instances
                .is_empty()
        );
    }

    #[test]
    fn vst3_seek_chases_current_chord_once_after_ring_overwrite() {
        use super::midi_event_index_tests::note;
        use float_plugin_sandbox::{SANDBOX_RING_BLOCKS, SandboxTransportInfo};

        // Cover ring overwrite, an intact (replayable) packet and a second
        // seek while the first reset is still pending.
        for (blocks, reseek) in [(SANDBOX_RING_BLOCKS, false), (1, false), (3, true)] {
            let mut graph = external_midi_graph();
            let track = &mut graph.tracks[0];
            let index = track.external_midi_processors[0];
            let chain = Arc::new(SandboxGainChain::vst3_instrument_for_test());
            track.processors[index].processor = CompiledProcessorKind::SandboxGain(chain.clone());
            let resume = 512 + (blocks * 128) as i64;
            track.midi_notes = vec![
                note(0, resume - 1, 59), // expires during reset
                note(0, resume + 128, 60),
                note(530, resume + 128, 64),    // starts during reset
                note(resume, resume + 128, 67), // starts on the ack boundary
            ];
            track.midi_note_off_indices = vec![0, 1, 2, 3];
            if reseek {
                track.midi_notes.push(note(9000, 11000, 72));
                track.midi_note_off_indices.push(4);
            }
            track.midi_events = vec![CompiledMidiEvent {
                clip_id: float_core::ClipId::from_uuid(uuid::Uuid::nil()),
                sample: 100,
                kind: MidiEventKind::ControlChange {
                    controller: 64,
                    value: 127,
                },
                channel: 0,
                muted: AtomicBool::new(false),
            }];
            let publish = |block: usize| {
                let epoch = if reseek && block != 0 { 2 } else { 1 };
                track
                    .native_automation_epoch
                    .store(epoch, Ordering::Release);
                let start = if reseek && block == 0 {
                    10000
                } else {
                    512 + (block * 128) as i64
                };
                for frame in 0..128 {
                    track.queue_external_midi_events(start + frame as i64, frame, true);
                }
                chain.push_transport_info(SandboxTransportInfo {
                    timeline_epoch: epoch,
                    ..Default::default()
                });
                chain.process_block_rt(128);
                assert_eq!(chain.input_submission_sequence_for_test(), block as u64 + 1);
                chain
                    .published_midi_events_for_test()
                    .1
                    .into_iter()
                    .map(|e| e.data)
                    .collect::<Vec<_>>()
            };
            let mut retired = publish(0);
            chain.request_instrument_reset_for_test();
            if reseek {
                retired.extend(publish(1));
                assert!(chain.finish_instrument_reset_for_test(1));
                // ACK of epoch 1 must not resume playback in epoch 2.
                retired.extend(publish(2));
                chain.request_instrument_reset_for_test();
                assert!(chain.finish_instrument_reset_for_test(3));
            } else {
                for block in 1..blocks {
                    retired.extend(publish(block));
                }
                assert_eq!(chain.finish_instrument_reset_for_test(1), blocks == 1);
            }
            let first = publish(blocks);
            let notes = |events: &[[u8; 3]], status| {
                events
                    .iter()
                    .filter(|e| e[0] == status)
                    .map(|e| e[1])
                    .collect::<Vec<_>>()
            };
            assert_eq!(notes(&first, 0x90), [60, 64, 67]);
            assert!(first.contains(&[0xb0, 64, 127]));
            assert!(notes(&retired, 0x90).is_empty());
            let next = publish(blocks + 1);
            assert!(notes(&next, 0x90).is_empty());
            assert_eq!(notes(&next, 0x80), [60, 64, 67]);
        }
    }

    #[test]
    fn bypass_chases_only_still_active_notes_when_enabled() {
        for chase in [false, true] {
            let (mut graph, chain) = local_bypass_graph();
            graph.set_note_chase_enabled(chase);
            let track = &mut graph.tracks[0];
            track.midi_notes = (0..17)
                .map(|i| {
                    super::midi_event_index_tests::note(
                        133 + i * 128,
                        if i == 16 { 2400 } else { 200 + i * 128 },
                        60,
                    )
                })
                .collect();
            track.midi_note_off_indices = (0..17).collect();
            let instance = track.processors[0].instance_id;
            render_bypass_block(&graph, 0, true);
            let initial = chain.input_submission_sequence_for_test();
            for b in 1..=17 {
                render_bypass_block(&graph, b * 128, true);
                assert_eq!(chain.input_submission_sequence_for_test(), initial);
                assert!(
                    !chain
                        .published_midi_events_for_test()
                        .1
                        .iter()
                        .any(|e| e.data[0] == 0x90)
                );
            }
            assert!(graph.set_effect_enabled(&[(instance, true)]));
            let first = render_bypass_block(&graph, 2304, true);
            assert!(first.iter().all(|s| *s == 0.0));
            let on = chain
                .published_midi_events_for_test()
                .1
                .into_iter()
                .filter(|e| e.data[0] == 0x90)
                .collect::<Vec<_>>();
            assert_eq!(on.len(), usize::from(chase));
            render_bypass_block(&graph, 2432, true);
            assert!(
                !chain
                    .published_midi_events_for_test()
                    .1
                    .iter()
                    .any(|e| e.data[0] == 0x90)
            );
            assert!(!chain.has_input_gap());
        }
    }

    #[test]
    fn bypass_skips_live_attacks_but_releases_prior_notes() {
        let (graph, chain) = local_bypass_graph();
        let track = &graph.tracks[0];
        let id = track.processors[0].instance_id;
        assert!(graph.set_effect_enabled(&[(id, true)]));
        graph.apply_live_note(track.id, 0, 60, 100, 0);
        render_bypass_block(&graph, 0, true);
        assert!(graph.set_effect_enabled(&[(id, false)]));
        graph.apply_live_note(track.id, 0, 61, 100, 1);
        graph.apply_live_note(track.id, 0, 60, 0, 2);
        render_bypass_block(&graph, 128, true);
        let events = chain.published_midi_events_for_test().1;
        assert!(!events.iter().any(|e| e.data[0] == 0x90));
        assert!(events.iter().any(|e| e.data == [0x80, 60, 0]));
    }

    #[test]
    fn bypass_suppresses_only_generated_lane_values() {
        let (mut graph, chain) = local_bypass_graph();
        graph.tracks[0].automation.push(CompiledAutomation {
            processor: 0,
            parameter: "gain".into(),
            values: CompiledAutomationValues::new(vec![
                CompiledAutomationPoint {
                    sample: 0,
                    value: 0.25,
                    curve: CurveShape::Hold,
                },
                CompiledAutomationPoint {
                    sample: 512,
                    value: 0.75,
                    curve: CurveShape::Hold,
                },
            ]),
            native_event_stride: 128,
        });
        let lane = &graph.tracks[0].automation[0].values;
        for b in 0..4 {
            render_bypass_block(&graph, b * 128, true);
        }
        assert_eq!(chain.input_submission_sequence_for_test(), 1);
        assert!(chain.published_parameter_events_for_test().is_empty());
        lane.apply_write(AutomationWrite::Touch, 0.5);
        render_bypass_block(&graph, 512, true);
        assert_eq!(chain.published_parameter_events_for_test()[0].value, 0.5);
        lane.apply_write(AutomationWrite::TouchEnd, 0.0);
        assert!(graph.set_effect_enabled(&[(graph.tracks[0].processors[0].instance_id, true)]));
        render_bypass_block(&graph, 640, true);
        assert_eq!(chain.published_parameter_events_for_test()[0].value, 0.75);
    }

    #[test]
    fn bypass_restores_the_full_delay_across_short_callbacks() {
        let (mut graph, _) = local_bypass_graph();
        let track = &mut graph.tracks[0];
        track.midi_notes = vec![super::midi_event_index_tests::note(133, 403, 60)];
        track.midi_note_off_indices = vec![0];
        let instance = track.processors[0].instance_id;
        render_bypass_block(&graph, 0, true);
        assert!(graph.set_effect_enabled(&[(instance, true)]));
        // Two 64-frame callbacks must still cover the full 128-frame delay.
        for start in [128, 192] {
            let out = render_bypass_samples::<128>(&graph, start, true);
            assert!(out.iter().all(|s| *s == 0.0), "early output at {start}");
        }
        let out = render_bypass_samples::<128>(&graph, 256, true);
        assert!(out.iter().any(|s| *s != 0.0));
    }

    #[test]
    fn bypass_stale_audio_when_no_control_was_sent() {
        let (mut graph, _) = local_bypass_graph();
        let track = &mut graph.tracks[0];
        track.midi_notes = vec![super::midi_event_index_tests::note(0, 1_000_000, 60)];
        track.midi_note_off_indices = vec![0];
        let instance = track.processors[0].instance_id;
        assert!(graph.set_effect_enabled(&[(instance, true)]));
        for b in 0..4 {
            render_bypass_block(&graph, b * 128, true);
        }
        graph.tracks[0].midi_notes[0]
            .muted
            .store(true, Ordering::Release);
        assert!(graph.set_effect_enabled(&[(instance, false)]));
        for b in 4..40 {
            render_bypass_block(&graph, b * 128, true);
        }
        assert!(graph.set_effect_enabled(&[(instance, true)]));
        assert!(
            render_bypass_block(&graph, 5120, true)
                .iter()
                .all(|s| *s == 0.0)
        );
    }

    // A port route taps the aligned bus: it must stay silent while bypassed.
    #[test]
    fn bypass_aligned_is_silent_on_control_blocks() {
        let (mut graph, chain) = local_bypass_graph();
        let track = &mut graph.tracks[0];
        track.midi_notes = vec![super::midi_event_index_tests::note(0, 1_000_000, 60)];
        track.midi_note_off_indices = vec![0];
        let instance = track.processors[0].instance_id;
        assert!(graph.set_effect_enabled(&[(instance, true)]));
        for b in 0..4 {
            render_bypass_block(&graph, b * 128, true);
        }
        assert!(graph.set_effect_enabled(&[(instance, false)]));
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 1.0
        }));
        let dry = render_bypass_block(&graph, 512, true);
        assert!(dry.iter().any(|s| *s != 0.0));
        let stage = graph.tracks[0]
            .staged
            .as_ref()
            .unwrap()
            .segments
            .iter()
            .find_map(|s| {
                if let StageSegment::Foreign(f) = s {
                    Some(f)
                } else {
                    None
                }
            })
            .unwrap();
        for bus in &stage.inputs {
            for frame in 0..128 {
                assert_eq!(crate::bus_stage::load(bus.left(), frame), 0.0);
                if bus.channels() == 2 {
                    assert_eq!(crate::bus_stage::load(bus.right(), frame), 0.0);
                }
            }
        }
        let peak = (0..128).fold(0.0_f32, |a, f| {
            a.max(crate::bus_stage::load(stage.aligned[0].left(), f).abs())
        });

        assert_eq!(peak, 0.0);
    }
    fn music_bypass_graph() -> (CompiledGraph, Arc<SandboxGainChain>) {
        let graph = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .compile(
                &{
                    let seed = builtin_midi_project();
                    let master = TrackId::from_uuid(uuid::Uuid::from_u128(0x5_799));
                    Project::new(
                        seed.meta().clone(),
                        vec![
                            seed.tracks()[0].clone(),
                            Track::new(master, TrackKind::Master, "Master"),
                        ],
                        MixerState::new(Some(master)),
                        Vec::new(),
                    )
                    .unwrap()
                },
                &PlaybackMedia::new(),
                1,
            )
            .unwrap();
        install_bypass_stage(graph)
    }

    // Model compilation with an adopted tenant and ledger, not the Legacy
    // in-place setter. The callback transfers the cursor only on adoption.
    fn music_rebuild(source: &CompiledGraph, enabled: bool) -> CompiledGraph {
        let (mut graph, _) = music_bypass_graph();
        let old = &source.tracks[0];
        let CompiledProcessorKind::SandboxGain(chain) = &old.processors[0].processor else {
            panic!()
        };
        let track = &mut graph.tracks[0];
        track.has_external_instrument = true;
        track.midi_notes = old.midi_notes.clone();
        track.midi_note_off_indices = old.midi_note_off_indices.clone();
        track.processors[0].processor = CompiledProcessorKind::SandboxGain(Arc::clone(chain));
        track.processors[0].bypassed = AtomicBool::new(!enabled);
        track.processors[0].timeline_midi_ledger = old.processors[0].timeline_midi_ledger.clone();
        track.timeline_midi_ledgers[0] = old.timeline_midi_ledgers[0].clone();
        track.staged = build_staged_chain(
            &track.processors,
            graph.block_frames,
            &BuiltinProcessorPool::default(),
            false,
        );
        graph
    }

    fn music_resume_packet() -> Vec<float_plugin_sandbox::SandboxMidiEvent> {
        use super::midi_event_index_tests::note;
        let (mut graph, chain) = music_bypass_graph();
        let track = &mut graph.tracks[0];
        track.has_external_instrument = true;
        track.midi_notes = vec![note(10, 128, 60), note(20, 512, 60)];
        track.midi_note_off_indices = vec![0, 1];
        render_bypass_block(&graph, 0, true);
        let next = music_rebuild(&graph, true);
        graph.copy_pdc_history_into(&next);
        assert_eq!(next.tracks[0].last_midi_sample.load(Ordering::Acquire), 127);
        render_bypass_block(&next, 128, true);
        chain.published_midi_events_for_test().1
    }

    #[test]
    fn bypass_music_release_precedes_chase() {
        let notes: Vec<_> = music_resume_packet()
            .into_iter()
            .filter(|e| e.data[1] == 60 && matches!(e.data[0], 0x80 | 0x90))
            .map(|e| (e.sample_offset, e.data[0]))
            .collect();
        assert_eq!(notes, [(0, 0x80), (0, 0x90)]);
    }

    #[test]
    fn bypass_music_release_voice_counts() {
        let mut seed = 238_u32;
        let mut draw = || {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            seed >> 16
        };
        let mut missing = 0;
        let mut extra = 0;
        let mut stuck = 0;
        for _ in 0..400 {
            let (mut graph, chain) = music_bypass_graph();
            let track = &mut graph.tracks[0];
            track.has_external_instrument = true;
            track.processors[0].set_bypassed(false);
            track.midi_notes = (0..8)
                .map(|_| {
                    let start = [10, 80, 140, 220, 256][draw() as usize % 5];
                    let end = [256, 300, 350, 400, 440][draw() as usize % 5].max(start + 1);
                    super::midi_event_index_tests::note(start, end, 60 + (draw() % 4) as u8)
                })
                .collect();
            track.midi_notes.sort_by_key(|n| n.start_sample);
            track.midi_note_off_indices = (0..8).collect();
            track
                .midi_note_off_indices
                .sort_by_key(|&i| track.midi_notes[i].end_sample);
            let (mut lost, mut doubled) = (false, false);
            let mut voices = [0usize; 128];
            for block in 0..4 {
                if block == 1 || block == 2 {
                    let next = music_rebuild(&graph, block == 2);
                    graph.copy_pdc_history_into(&next);
                    graph = next;
                }
                let seq = chain.input_submission_sequence_for_test();
                render_bypass_block(&graph, block * 128, true);
                let events = chain.published_midi_events_for_test().1;
                let sent = seq != chain.input_submission_sequence_for_test();
                let mut packet = events.iter().filter(|_| sent).peekable();
                for offset in 0..128 {
                    while let Some(event) = packet.next_if(|e| e.sample_offset == offset) {
                        let count = &mut voices[event.data[1] as usize];
                        match event.data[0] {
                            0x90 => *count += 1,
                            0x80 => *count = count.saturating_sub(1),
                            _ => (),
                        }
                    }
                    if block >= 2 {
                        let mut expected = [0usize; 4];
                        let sample = (block * 128 + u64::from(offset)) as i64;
                        for n in &graph.tracks[0].midi_notes {
                            if n.start_sample <= sample && sample < n.end_sample {
                                expected[usize::from(n.key - 60)] += 1;
                            }
                        }
                        lost |= voices[60..64].iter().zip(expected).any(|(&v, e)| v < e);
                        doubled |= voices[60..64].iter().zip(expected).any(|(&v, e)| v > e);
                    }
                }
                assert!(packet.next().is_none());
            }
            missing += usize::from(lost);
            extra += usize::from(doubled);
            stuck += usize::from(voices != [0; 128]);
        }
        eprintln!("400 cases: missing={missing} extra={extra} stuck={stuck}");
        assert_eq!((missing, extra, stuck), (0, 0, 0));
    }

    // The local tenant has one stereo bus. Treat it as sidechain-only and
    // inject a block marker at the tap before the destination runs.
    fn attach_delayed_sidechain(graph: &mut CompiledGraph) {
        graph.tracks[0].route_tap = Some(RouteTap::new());
        let staged = graph.tracks[0].staged.as_mut().unwrap();
        let StageSegment::Foreign(stage) = &mut staged.segments[0] else {
            panic!()
        };
        Arc::get_mut(stage).unwrap().main_input = None;
        let delay = crate::bus_stage::RouteDelay::new(64);
        delay.set_delay(64);
        graph.port_routes.push(CompiledPortRoute {
            source_track: 0,
            source: RouteSource::TrackOutput { pre_fader: true },
            destination_track: 0,
            destination: RouteDestination::Stage {
                segment: 0,
                input: 0,
                processor: 0,
            },
            gain: 1.0,
            enabled: true,
            channel_mode: PluginBusChannelMode::Native,
            delay,
            uncompensated: AtomicBool::new(false),
            warning_instance: graph.tracks[0].processors[0].instance_id,
            send_index: 0,
        });
    }

    fn bypass_input(graph: &CompiledGraph) -> &float_plugin_sandbox::SandboxBusBuffer {
        let StageSegment::Foreign(stage) = &graph.tracks[0].staged.as_ref().unwrap().segments[0]
        else {
            panic!()
        };
        &stage.inputs[0]
    }

    fn check_bypass_sidechain(music: bool) {
        let (mut graph, chain) = if music {
            music_bypass_graph()
        } else {
            local_bypass_graph()
        };
        attach_delayed_sidechain(&mut graph);
        let id = graph.tracks[0].processors[0].instance_id;
        graph.tracks[0].processors[0].set_bypassed(false);
        for block in 1..=5 {
            if block == 2 || block == 5 {
                if music {
                    let mut next = music_rebuild(&graph, block == 5);
                    attach_delayed_sidechain(&mut next);
                    graph.copy_pdc_history_into(&next);
                    graph = next;
                } else {
                    assert!(graph.set_effect_enabled(&[(id, block == 5)]));
                    // resolve_pdc cannot infer the synthetic tap's source lag.
                    graph.port_routes[0].delay.set_delay(64);
                }
            }
            for sample in &graph.tracks[0].route_tap.as_ref().unwrap().pre_fader[..128] {
                sample.store(block as f32, -(block as f32));
            }
            assert!(chain.push_parameter_event(SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 0,
                value: 1.0
            }));
            let before = chain.input_submission_sequence_for_test();
            render_bypass_block(&graph, (block - 1) * 128, true);
            assert_eq!(chain.input_submission_sequence_for_test(), before + 1);
            let input = bypass_input(&graph);
            for frame in 0..128 {
                let expected = match block {
                    1 | 5 if frame >= 64 => block as f32,
                    5 if !music => 4.0,
                    _ => 0.0,
                };
                assert_eq!(
                    crate::bus_stage::load(input.left(), frame),
                    expected,
                    "block {block} frame {frame}"
                );
                assert_eq!(crate::bus_stage::load(input.right(), frame), -expected);
            }
        }
    }

    #[test]
    fn bypass_release_sidechain_legacy() {
        check_bypass_sidechain(false);
    }

    #[test]
    fn bypass_release_sidechain_music() {
        check_bypass_sidechain(true);
    }

    #[test]
    fn bypass_release_dry_delay_keeps_wet_input() {
        let (mut graph, _) = local_bypass_graph();
        let track = &mut graph.tracks[0];
        track.midi_notes = vec![super::midi_event_index_tests::note(0, 4096, 60)];
        track.midi_note_off_indices = vec![0];
        let delay = crate::bus_stage::RouteDelay::new(128);
        delay.set_delay(128);
        track.processors[0].bypass_delay = Some(Arc::new(delay));
        for b in 0..5 {
            render_bypass_block(&graph, b * 128, true);
        }
        let input = bypass_input(&graph);
        for channel in [input.left(), input.right()] {
            assert!((0..128).any(|i| crate::bus_stage::load(channel, i) != 0.0));
        }
    }

    #[test]
    fn bypass_release_silences_second_quantum_slice() {
        let (mut graph, chain) = music_bypass_graph();
        attach_delayed_sidechain(&mut graph);
        // The first slice's marker reaches the input only in the second slice.
        for sample in &graph.tracks[0].route_tap.as_ref().unwrap().pre_fader[..64] {
            sample.store(0.5, -0.5);
        }
        let input = bypass_input(&graph);
        for channel in [input.left(), input.right()] {
            for i in 0..128 {
                crate::bus_stage::store(channel, i, 1.0);
            }
        }
        let (_, mut receiver) = crate::event::event_queue(1);
        let ctx = TransportRenderContext {
            playing: true,
            recording: false,
            loop_enabled: false,
            loop_start: 0,
            loop_end: 0,
            timeline_epoch: 0,
            transport_epoch: 0,
        };
        let before = chain.input_submission_sequence_for_test();
        for offset in [0, 64] {
            graph.render_chunk(
                offset as u64,
                &mut [0.0; 128],
                Some(&mut receiver),
                offset,
                ctx,
                None,
                CallbackQuantum {
                    offset,
                    frames: 128,
                },
            );
            if offset == 0 {
                assert_eq!(crate::bus_stage::load(input.left(), 64), 1.0);
            }
        }
        assert_eq!(chain.input_submission_sequence_for_test(), before + 1);
        for channel in [input.left(), input.right()] {
            for i in 0..128 {
                assert_eq!(crate::bus_stage::load(channel, i), 0.0, "frame {i}");
            }
        }
    }

    #[test]
    fn bypass_music_adoption_chases_once_across_intervening_rebuilds() {
        for enabled_path in [&[true][..], &[true, true], &[true, false, true]] {
            let (mut graph, chain) = music_bypass_graph();
            graph.tracks[0].has_external_instrument = true;
            graph.tracks[0].midi_notes = vec![super::midi_event_index_tests::note(10, 1024, 60)];
            graph.tracks[0].midi_note_off_indices = vec![0];
            render_bypass_block(&graph, 0, true);
            for &enabled in enabled_path {
                let mut next = music_rebuild(&graph, enabled);
                next.tracks[0].automation.push(CompiledAutomation {
                    processor: 0,
                    parameter: "gain".into(),
                    values: CompiledAutomationValues::new(vec![CompiledAutomationPoint {
                        sample: 0,
                        value: 0.25,
                        curve: CurveShape::Hold,
                    }]),
                    native_event_stride: 128,
                });
                // Another track changes concurrently; only the MIDI program matters.
                next.tracks[1]
                    .gain_db_bits
                    .store((-3.0_f64).to_bits(), Ordering::Relaxed);
                graph.copy_pdc_history_into(&next);
                assert_eq!(next.tracks[0].last_midi_sample.load(Ordering::Acquire), 127);
                if !enabled {
                    assert!(
                        !next.tracks[0].timeline_midi_ledgers[0]
                            .as_ref()
                            .unwrap()
                            .chase_on_resume
                            .load(Ordering::Acquire)
                    );
                }
                graph = next;
            }
            render_bypass_block(&graph, 128, true);
            let events = chain.published_midi_events_for_test().1;
            assert_eq!(
                events.iter().filter(|e| e.data == [0x90, 60, 100]).count(),
                1
            );
            assert_eq!(chain.published_parameter_events_for_test()[0].value, 0.25);
            render_bypass_block(&graph, 256, true);
            assert!(chain.published_midi_events_for_test().1.is_empty());
        }
    }

    #[test]
    fn bypass_music_changed_notes_use_discontinuity_chase() {
        let (mut source, chain) = music_bypass_graph();
        source.tracks[0].has_external_instrument = true;
        source.tracks[0].midi_notes = vec![super::midi_event_index_tests::note(10, 1000, 60)];
        source.tracks[0].midi_note_off_indices = vec![0];
        render_bypass_block(&source, 0, true);
        let mut target = music_rebuild(&source, true);
        target.tracks[0].midi_notes[0].key = 62;
        source.copy_pdc_history_into(&target);
        assert_eq!(
            target.tracks[0].last_midi_sample.load(Ordering::Acquire),
            i64::MIN
        );
        render_bypass_block(&target, 128, true);
        let keys: Vec<_> = chain
            .published_midi_events_for_test()
            .1
            .into_iter()
            .filter(|e| e.data[0] == 0x90)
            .map(|e| e.data[1])
            .collect();
        assert_eq!(keys, [62]);
    }

    #[test]
    fn bypass_overlap_replenishes_only_missing_voices() {
        for held in [0, 1, 2] {
            let (mut graph, chain) = local_bypass_graph();
            let track = &mut graph.tracks[0];
            track.midi_notes = (0..3)
                .map(|i| super::midi_event_index_tests::note(10 + i * 128, 600 + i * 128, 60))
                .collect();
            track.midi_note_off_indices = vec![0, 1, 2];
            let id = track.processors[0].instance_id;
            for b in 0..3 {
                assert!(graph.set_effect_enabled(&[(id, b < held)]));
                render_bypass_block(&graph, b * 128, true);
            }
            assert!(graph.set_effect_enabled(&[(id, true)]));
            render_bypass_block(&graph, 384, true);
            assert_eq!(
                chain
                    .published_midi_events_for_test()
                    .1
                    .iter()
                    .filter(|e| e.data[0] == 0x90)
                    .count(),
                3 - held as usize
            );
            render_bypass_block(&graph, 512, true);
            let ledger = graph.tracks[0].timeline_midi_ledgers[0].as_ref().unwrap();
            assert_eq!(ledger.note_counts[60].load(Ordering::Relaxed), 2);
        }
    }

    #[test]
    fn bypass_music_seek_does_not_attack_a_held_note() {
        let (mut graph, chain) = music_bypass_graph();
        graph.tracks[0].midi_notes = vec![super::midi_event_index_tests::note(200, 1200, 61)];
        graph.tracks[0].midi_note_off_indices = vec![0];
        render_bypass_block(&graph, 0, true);
        render_bypass_block(&graph, 500, true);
        let events = chain.published_midi_events_for_test().1;
        assert!(events.iter().any(|e| e.data[0] == 0xb0));
        assert!(!events.iter().any(|e| e.data[0] == 0x90));
    }

    #[test]
    fn bypass_music_loop_quantum() {
        let (mut graph, chain) = music_bypass_graph();
        graph.tracks[0].midi_notes = vec![super::midi_event_index_tests::note(50, 500, 61)];
        graph.tracks[0].midi_note_off_indices = vec![0];
        let (_, mut receiver) = crate::event::event_queue(1);
        let ctx = TransportRenderContext {
            playing: true,
            recording: false,
            loop_enabled: true,
            loop_start: 128,
            loop_end: 1088,
            timeline_epoch: 0,
            transport_epoch: 0,
        };
        let mut pos = 0_u64;
        for cb in 0..9 {
            let mut out = [0.0_f32; 256];
            let before = chain.input_submission_sequence_for_test();
            let mut off = 0_usize;
            while off < 128 {
                if pos >= 1088 {
                    pos = 128;
                }
                let n = (128 - off).min((1088 - pos) as usize);
                graph.render_chunk(
                    pos,
                    &mut out[off * 2..(off + n) * 2],
                    Some(&mut receiver),
                    off,
                    ctx,
                    None,
                    CallbackQuantum {
                        offset: off,
                        frames: 128,
                    },
                );
                pos += n as u64;
                off += n;
            }
            let sent = chain.input_submission_sequence_for_test() - before;
            assert!(sent <= 1);
            if cb == 8 {
                assert_eq!(sent, 1);
                let (frames, midi) = chain.published_midi_events_for_test();
                assert_eq!(frames, 128);
                assert!(!midi.iter().any(|e| e.data[0] == 0x90));
                assert!(
                    midi.iter()
                        .any(|e| e.sample_offset == 64 && e.data[0] == 0xb0)
                );
            }
        }
        assert!(!chain.has_input_gap());
    }

    #[test]
    fn bypass_blocked_recovery_keeps_dry_audio() {
        let (mut graph, chain) = local_bypass_graph();
        graph.tracks[0].midi_notes = vec![super::midi_event_index_tests::note(0, 1000, 60)];
        graph.tracks[0].midi_note_off_indices = vec![0];
        assert!(chain.push_parameter_event(SandboxParameterEvent {
            sample_offset: 0,
            parameter_id: 0,
            value: 0.25
        }));
        chain.block_recovery_for_test();
        let out = render_bypass_block(&graph, 0, true);
        assert!(out.iter().any(|s| *s != 0.0));
        assert_eq!(chain.input_submission_sequence_for_test(), 0);
    }

    #[test]
    fn bypass_does_not_duplicate_a_previously_held_voice() {
        let (mut graph, chain) = local_bypass_graph();
        let track = &mut graph.tracks[0];
        track.midi_notes = vec![super::midi_event_index_tests::note(10, 410, 60)];
        track.midi_note_off_indices = vec![0];
        let id = track.processors[0].instance_id;
        assert!(graph.set_effect_enabled(&[(id, true)]));
        render_bypass_block(&graph, 0, true);
        assert!(
            chain
                .published_midi_events_for_test()
                .1
                .iter()
                .any(|e| e.data[0] == 0x90)
        );
        assert!(graph.set_effect_enabled(&[(id, false)]));
        render_bypass_block(&graph, 128, true);
        assert!(graph.set_effect_enabled(&[(id, true)]));
        render_bypass_block(&graph, 256, true);
        assert!(chain.published_midi_events_for_test().1.is_empty());
        assert!(graph.set_effect_enabled(&[(id, false)]));
        render_bypass_block(&graph, 384, true);
        assert_eq!(
            chain.published_midi_events_for_test().1[0].data,
            [0x80, 60, 0]
        );
    }

    #[test]
    fn inline_capture_rejects_an_unsettled_editor_boundary() {
        let graph = external_midi_graph();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x5_700));
        let initial = graph.capture_external_plugin_states();
        assert!(initial.states.iter().any(|(id, _)| *id == instance));
        graph
            .native_plugin_editor(instance)
            .unwrap()
            .mark_capture_uncertain();
        let captured = graph.capture_external_plugin_states();
        assert!(captured.states.is_empty());
        assert_eq!(captured.failed_instances, vec![instance]);
    }

    #[test]
    fn transport_info_preserves_recording_flag_independently_of_playing() {
        let graph = external_midi_graph();
        let recording = graph.transport_info(
            128,
            TransportRenderContext {
                playing: false,
                recording: true,
                loop_enabled: true,
                loop_start: 0,
                loop_end: 48_000,
                timeline_epoch: 7,
                transport_epoch: 0,
            },
        );
        assert_eq!(recording.flags & TRANSPORT_FLAG_VALID, TRANSPORT_FLAG_VALID);
        assert_eq!(
            recording.flags & TRANSPORT_FLAG_RECORDING,
            TRANSPORT_FLAG_RECORDING
        );
        assert_eq!(recording.flags & TRANSPORT_FLAG_PLAYING, 0);
        assert_eq!(recording.cycle_start_music, 0.0);
        assert_eq!(recording.cycle_end_music, 2.0);
        assert_eq!(recording.timeline_epoch, 7);
        assert_eq!(
            recording.flags & TRANSPORT_FLAG_CYCLING,
            TRANSPORT_FLAG_CYCLING
        );

        let playing = graph.transport_info(
            256,
            TransportRenderContext {
                playing: true,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 8,
                transport_epoch: 0,
            },
        );
        assert_eq!(playing.flags & TRANSPORT_FLAG_RECORDING, 0);
        assert_eq!(
            playing.flags & TRANSPORT_FLAG_PLAYING,
            TRANSPORT_FLAG_PLAYING
        );
        assert_eq!(playing.flags & TRANSPORT_FLAG_CYCLING, 0);
    }

    #[test]
    fn stateful_planar_adapter_matches_independent_frame_reference_across_partitions() {
        for requested_partition in [0, 1, 31, 64, 127, 128, 257, 1024, 4096] {
            let partition = requested_partition.max(1);
            let total = (partition * 2 + 17).max(513);
            let adapter_graph = stateful_limiter_graph();
            let reference_graph = stateful_limiter_graph();
            let adapter = limiter_processor(&adapter_graph);
            let reference = limiter_processor(&reference_graph);
            let mut expected = Vec::with_capacity(total * 2);
            let mut actual = Vec::with_capacity(total * 2);
            let mut saw_non_unity_processing = false;
            let mut saw_delayed_tail = false;
            for frame in 0..total {
                let phase = (frame % 113) as f32 / 112.0;
                let (left, right) = if frame >= total - 512 {
                    (0.0, 0.0)
                } else if frame % 71 == 0 {
                    (0.96, -0.91)
                } else {
                    (phase * 1.72 - 0.86, 0.78 - phase * 1.51)
                };
                let (mut ref_left, mut ref_right) = (left, right);
                scheduled_limiter_context(reference, frame);
                reference.process_frame(&mut ref_left, &mut ref_right);
                saw_non_unity_processing |=
                    (ref_left - left).abs() > 1.0e-5 || (ref_right - right).abs() > 1.0e-5;
                saw_delayed_tail |= frame >= total - 512
                    && frame < total - 128
                    && (ref_left.abs() > 1.0e-6 || ref_right.abs() > 1.0e-6);
                expected.extend([ref_left, ref_right]);
                actual.extend([left, right]);
            }
            assert!(saw_non_unity_processing, "partition {requested_partition}");
            assert!(saw_delayed_tail, "partition {requested_partition}");

            let mut position = 0;
            if requested_partition == 0 {
                let empty: [std::sync::atomic::AtomicU32; 0] = [];
                let mut callbacks = 0;
                assert!(adapter.process_planar_block(&empty, &empty, 0, |_| callbacks += 1));
                assert_eq!(callbacks, 0);
            }
            while position < total {
                let frames = partition.min(total - position);
                let left = actual[position * 2..(position + frames) * 2]
                    .iter()
                    .step_by(2)
                    .map(|sample| std::sync::atomic::AtomicU32::new(sample.to_bits()))
                    .collect::<Vec<_>>();
                let right = actual[position * 2 + 1..(position + frames) * 2]
                    .iter()
                    .step_by(2)
                    .map(|sample| std::sync::atomic::AtomicU32::new(sample.to_bits()))
                    .collect::<Vec<_>>();
                assert!(
                    adapter.process_planar_block(&left, &right, frames, |offset| {
                        scheduled_limiter_context(adapter, position + offset);
                    })
                );
                for frame in 0..frames {
                    actual[(position + frame) * 2] =
                        f32::from_bits(left[frame].load(Ordering::Relaxed));
                    actual[(position + frame) * 2 + 1] =
                        f32::from_bits(right[frame].load(Ordering::Relaxed));
                }
                position += frames;
            }
            assert_eq!(actual, expected, "partition {requested_partition}");
        }
    }

    #[test]
    fn malformed_planar_adapter_shapes_leave_samples_callback_and_dsp_state_untouched() {
        let adapter_graph = stateful_limiter_graph();
        let reference_graph = stateful_limiter_graph();
        let adapter = limiter_processor(&adapter_graph);
        let reference = limiter_processor(&reference_graph);
        for (left_len, right_len, frames) in [(0, 1, 1), (2, 1, 2), (1, 2, 2)] {
            let left = (0..left_len)
                .map(|index| std::sync::atomic::AtomicU32::new((0.25 + index as f32).to_bits()))
                .collect::<Vec<_>>();
            let right = (0..right_len)
                .map(|index| std::sync::atomic::AtomicU32::new((-0.5 - index as f32).to_bits()))
                .collect::<Vec<_>>();
            let before_left = left
                .iter()
                .map(|sample| sample.load(Ordering::Relaxed))
                .collect::<Vec<_>>();
            let before_right = right
                .iter()
                .map(|sample| sample.load(Ordering::Relaxed))
                .collect::<Vec<_>>();
            let mut callbacks = 0;
            assert!(!adapter.process_planar_block(&left, &right, frames, |_| callbacks += 1));
            assert_eq!(callbacks, 0);
            assert_eq!(
                left.iter()
                    .map(|v| v.load(Ordering::Relaxed))
                    .collect::<Vec<_>>(),
                before_left
            );
            assert_eq!(
                right
                    .iter()
                    .map(|v| v.load(Ordering::Relaxed))
                    .collect::<Vec<_>>(),
                before_right
            );
        }

        let left = [std::sync::atomic::AtomicU32::new(0.93_f32.to_bits())];
        let right = [std::sync::atomic::AtomicU32::new((-0.77_f32).to_bits())];
        let mut adapter_callbacks = 0;
        assert!(adapter.process_planar_block(&left, &right, 1, |frame| {
            adapter_callbacks += 1;
            scheduled_limiter_context(adapter, frame);
        }));
        scheduled_limiter_context(reference, 0);
        let (mut expected_left, mut expected_right) = (0.93, -0.77);
        reference.process_frame(&mut expected_left, &mut expected_right);
        assert_eq!(adapter_callbacks, 1);
        assert_eq!(
            f32::from_bits(left[0].load(Ordering::Relaxed)),
            expected_left
        );
        assert_eq!(
            f32::from_bits(right[0].load(Ordering::Relaxed)),
            expected_right
        );
    }

    #[test]
    fn foreign_cycle_context_keeps_physical_offsets_distinct_from_delayed_content() {
        let graph = external_midi_graph();
        let mut transport = TransportRenderContext {
            playing: true,
            recording: false,
            loop_enabled: true,
            loop_start: 460,
            loop_end: 497,
            timeline_epoch: 10,
            transport_epoch: 20,
        };
        // This is a clock/seam test, not native fixed-quantum cycle qualification.
        // A stage lags by 128 physical samples across a 37-sample cycle.
        for cycle in 0..12_u64 {
            transport.timeline_epoch = 10 + cycle;
            let physical = graph.record_render_time(460, 37, transport);
            assert_eq!(physical, cycle * 37);
            let (records, count) = graph
                .staged_transport_subspans(physical, 37, 128, transport)
                .unwrap();
            assert_eq!(records[0].frame_offset, 0);
            let mut covered = 0;
            for record in &records[..count] {
                assert_eq!(record.frame_offset, covered);
                for local in 0..record.frames {
                    let delayed = physical as i64 + i64::from(covered + local) - 128;
                    let expected = 460 + if delayed < 0 { delayed } else { delayed % 37 };
                    assert_eq!(record.content_start + i64::from(local), expected);
                }
                covered += record.frames;
            }
            assert_eq!(covered, 37);
            let base = graph.transport_info(460, transport);
            assert_no_alloc::reset_violation_count();
            let mut projected = base;
            assert_no_alloc::assert_no_alloc(|| {
                projected = graph.staged_transport_info(base, records[0]);
            });
            assert_eq!(assert_no_alloc::violation_count(), 0);
            assert_eq!(projected.project_time_samples, records[0].content_start);
            assert_eq!(projected.timeline_epoch, transport.timeline_epoch);
            assert_eq!(projected.cycle_start_music, base.cycle_start_music);
            assert_eq!(projected.cycle_end_music, base.cycle_end_music);
        }
        // A seek starts a new physical history epoch, not another old-cycle wrap.
        transport.transport_epoch += 1;
        transport.timeline_epoch += 1;
        let physical = graph.record_render_time(5_000, 128, transport);
        let (records, count) = graph
            .staged_transport_subspans(physical, 128, 128, transport)
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(records[0].content_start, 4_872);
    }

    #[test]
    fn rich_preroll_after_short_loop_uses_epoch_origin_before_lag_is_retained() {
        let graph = external_midi_graph();
        let snapshot_at = |sample| {
            let beat = graph.beat_at_sample(sample);
            let tick = BeatTick::new((beat * TICKS_PER_QUARTER as f64).round() as i64)
                .unwrap_or(BeatTick::ZERO);
            let (signature, _) = meter_position(&graph.meter_map, tick);
            crate::transport_map::MusicalSnapshot {
                beat,
                tempo: graph.tempo_at_sample(sample),
                signature_numerator: u32::from(signature.numerator()),
                signature_denominator: u32::from(signature.denominator()),
                flags: TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_PLAYING | TRANSPORT_FLAG_CYCLING,
            }
        };
        let first = graph
            .transport_map
            .record_with_context(0, 64, 11, true, true, snapshot_at);
        let second = graph
            .transport_map
            .record_with_context(0, 64, 11, true, true, snapshot_at);
        assert_eq!((first, second), (0, 64));

        let (preroll, preroll_count) = graph
            .staged_transport_subspans(
                first,
                224,
                224,
                TransportRenderContext {
                    playing: true,
                    recording: false,
                    loop_enabled: true,
                    loop_start: 0,
                    loop_end: 64,
                    timeline_epoch: 11,
                    transport_epoch: 0,
                },
            )
            .unwrap();
        assert_eq!(preroll_count, 1);
        assert_eq!(preroll[0].content_start, -224);
        assert_eq!(preroll[0].frames, 224);
        assert_eq!(
            preroll[0].content_start + i64::from(preroll[0].frames) - 1,
            -1
        );

        let (spans, count) = graph
            .staged_transport_subspans(
                second,
                1,
                224,
                TransportRenderContext {
                    playing: true,
                    recording: false,
                    loop_enabled: true,
                    loop_start: 0,
                    loop_end: 64,
                    timeline_epoch: 11,
                    transport_epoch: 0,
                },
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(spans[0].content_start, -160);
        assert_eq!(spans[0].loop_iteration, 0);
        assert_eq!(
            f64::from_bits(spans[0].tempo_f64_bits),
            graph.tempo_at_sample(-160)
        );
        assert_eq!(spans[0].beat_f64_bits, graph.beat_at_sample(-160).to_bits());
        assert_eq!(
            spans[0].transport_flags,
            TRANSPORT_FLAG_VALID | TRANSPORT_FLAG_PLAYING | TRANSPORT_FLAG_CYCLING
        );
    }

    #[test]
    fn stopped_transport_subspans_group_constant_timeline_positions() {
        let graph = external_midi_graph();
        graph
            .transport_map
            .record_with_context(24, 64, 12, false, false, |_| {
                crate::transport_map::MusicalSnapshot {
                    beat: 0.5,
                    tempo: 120.0,
                    signature_numerator: 4,
                    signature_denominator: 4,
                    flags: TRANSPORT_FLAG_VALID,
                }
            });
        let (spans, count) = graph
            .staged_transport_subspans(
                0,
                64,
                0,
                TransportRenderContext {
                    playing: false,
                    recording: false,
                    loop_enabled: false,
                    loop_start: 0,
                    loop_end: 64,
                    timeline_epoch: 12,
                    transport_epoch: 0,
                },
            )
            .unwrap();
        assert_eq!(count, 1);
        assert_eq!(spans[0].content_start, 24);
        assert_eq!(spans[0].frames, 64);
        assert_eq!(spans[0].transport_flags, TRANSPORT_FLAG_VALID);
    }

    fn builtin_midi_project() -> Project {
        let sample_rate = 48_000;
        let effect = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0x5_703)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "builtin-midi-test",
            0,
        );
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x5_704)),
            TrackKind::Midi,
            "MIDI test",
            Vec::new(),
            vec![effect],
            Vec::new(),
            TrackMixState::default(),
        );
        Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x5_705)),
                sample_rate,
                TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    fn builtin_midi_graph() -> CompiledGraph {
        GraphCompiler::default()
            .compile(&builtin_midi_project(), &PlaybackMedia::new(), 1)
            .unwrap()
    }

    #[test]
    fn midi_export_matches_playback_past_the_clip_extent() {
        use float_core::{
            Clip, ClipFades, ClipId, MeterSegment, MidiClipContent, Note, ProjectRevision,
            TempoChangeId,
        };
        use float_media::{MidiExportArgs, MidiExportRangeKind, MidiFile, export_midi};
        let beat = |q: i64| BeatTick::new(q * TICKS_PER_QUARTER).unwrap();
        let seed = builtin_midi_project();
        let tempo = seed
            .meta()
            .tempo_map()
            .add_change(
                TempoChangeId::from_uuid(uuid::Uuid::new_v4()),
                beat(2),
                60.0,
            )
            .unwrap();
        let meter = MeterMap::new(vec![
            MeterSegment::new(beat(0), TimeSignature::new(4, 4).unwrap()).unwrap(),
            MeterSegment::new(beat(2), TimeSignature::new(3, 8).unwrap()).unwrap(),
        ])
        .unwrap();
        let clip = |placement, notes, muted| {
            let mut clip = Clip::new(
                ClipId::from_uuid(uuid::Uuid::new_v4()),
                placement,
                ClipExtent::Musical { len: beat(1) },
                ClipContent::Midi(MidiClipContent {
                    notes,
                    events: Vec::new(),
                    local_start: beat(1),
                    local_len: beat(7),
                }),
                ClipFades::default(),
                float_core::Db::UNITY,
            )
            .unwrap();
            clip.muted = muted;
            clip
        };
        let absolute = clip(
            ClipPlacement::Absolute {
                start: tempo.beat_to_sample(beat(1)),
            },
            vec![
                Note::new(beat(1), beat(1), 60, 100),
                Note::new(beat(5), beat(1), 67, 100), // clip ends at beat 2; this starts at beat 5
                Note::new(beat(4), beat(1), 70, 0),
                Note::new(beat(4), beat(0), 71, 100),
            ],
            false,
        );
        let clip_end = tempo
            .beat_to_sample(absolute.end_beat(&tempo).unwrap())
            .get();
        let musical = ClipPlacement::Musical { start: beat(7) };
        let hidden = |key, name, mute| {
            Track::with_clips(
                TrackId::from_uuid(uuid::Uuid::new_v4()),
                TrackKind::Midi,
                name,
                vec![clip(
                    musical,
                    vec![Note::new(beat(1), beat(1), key, 100)],
                    false,
                )],
                TrackMixState {
                    mute,
                    ..Default::default()
                },
            )
        };
        let track = &seed.tracks()[0];
        let visible = |main_clip| {
            Track::from_parts(
                track.id(),
                TrackKind::Midi,
                "Visible",
                vec![
                    main_clip,
                    clip(musical, vec![Note::new(beat(1), beat(1), 75, 100)], true),
                ],
                track.chain().to_vec(),
                Vec::new(),
                TrackMixState::default(),
            )
        };
        let mut valid_clip = absolute.clone();
        valid_clip.placement = ClipPlacement::Musical { start: beat(1) };
        let mut project = Project::new(
            ProjectMeta::with_meter_map(1, seed.meta().project_id(), 48_000, tempo, meter).unwrap(),
            vec![visible(valid_clip), hidden(78, "Muted track", true)],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        // Project validation currently forbids absolute MIDI; inject it only into
        // this test fixture to exercise the graph compiler's existing legacy branch.
        let absolute_id = absolute.id;
        project.tracks_mut()[0] = visible(absolute);
        assert!(
            matches!(project.validate(), Err(float_core::ProjectError::InvalidMidiTimeDomain(id)) if id == absolute_id)
        );
        let graph = GraphCompiler::default()
            .compile(&project, &PlaybackMedia::new(), 1)
            .unwrap();
        let late = graph.tracks[0]
            .midi_notes
            .iter()
            .find(|note| note.key == 67)
            .unwrap();
        assert!(late.start_sample > clip_end);
        let mut output = [0.0; 256];
        graph
            .render_offline_block_checked(late.start_sample as u64 - 128, &mut output)
            .unwrap();
        assert!(output.iter().all(|sample| *sample == 0.0));
        graph
            .render_offline_block_checked(late.start_sample as u64, &mut output)
            .unwrap();
        assert!(
            output.iter().any(|sample| sample.abs() > 1e-6),
            "a note entirely after extent must actually sound"
        );
        let dir = tempfile::tempdir().unwrap();
        let args = MidiExportArgs {
            output_path: dir.path().join("song.mid"),
            track_ids: None,
            include_muted: false,
            range_kind: MidiExportRangeKind::All,
        };
        export_midi(&project, "Song", ProjectRevision::ZERO, &args, false).unwrap();
        let exported = MidiFile::read(&args.output_path).unwrap();
        assert_eq!(exported.tracks.len(), 2);
        assert_eq!(exported.meter_changes[1].numerator, 3);
        let ratio = TICKS_PER_QUARTER / i64::from(exported.ticks_per_quarter);
        let file_beat = |ticks: u64| BeatTick::new(ticks as i64 * ratio).unwrap();
        let mut exported_tempo = TempoMap::constant(48_000, exported.tempo_changes[0].bpm).unwrap();
        for change in &exported.tempo_changes[1..] {
            exported_tempo = exported_tempo
                .add_change(
                    TempoChangeId::from_uuid(uuid::Uuid::new_v4()),
                    file_beat(change.tick),
                    change.bpm,
                )
                .unwrap();
        }
        let read_notes: Vec<_> = exported.tracks[1]
            .notes
            .iter()
            .map(|note| {
                (
                    exported_tempo.beat_to_sample(file_beat(note.tick)).get(),
                    exported_tempo
                        .beat_to_sample(file_beat(note.tick + note.len))
                        .get(),
                    note.key,
                    note.velocity,
                )
            })
            .collect();
        let compiled: Vec<_> = graph.tracks[0]
            .midi_notes
            .iter()
            .filter(|note| !note.muted.load(Ordering::Acquire))
            .map(|note| (note.start_sample, note.end_sample, note.key, note.velocity))
            .collect();
        assert_eq!(read_notes.len(), 2);
        assert_eq!(read_notes, compiled);
    }

    #[test]
    fn track_chase_emits_pitch_bend_sensitivity_before_pitch() {
        let mut graph = builtin_midi_graph();
        let track = &mut graph.tracks[0];
        track.pitch_bend_range = 12;
        let mut events = Vec::new();
        track.for_each_controller_chase(0, |channel, kind| events.push((channel, kind)));
        let expected = [(101, 0), (100, 0), (6, 12), (38, 0), (101, 127), (100, 127)];
        for (index, (controller, value)) in expected.into_iter().enumerate() {
            assert_eq!(
                events[index],
                (0, MidiEventKind::ControlChange { controller, value })
            );
        }
        assert!(
            events
                .iter()
                .skip(6)
                .any(|(_, kind)| matches!(kind, MidiEventKind::PitchBend { .. }))
        );
    }

    #[test]
    fn hosted_effects_reject_instrument_audition() {
        let mut graph = builtin_midi_graph();
        let processor = &mut graph.tracks[0].processors[0];
        let instance = processor.instance_id;
        processor.processor = CompiledProcessorKind::Hosted {
            chain_index: 0,
            kind: HostedProcessorKind::Eq,
        };
        assert!(!graph.can_trigger_instrument_note(instance));
        assert!(!graph.dispatch_instrument_note(instance, 60, 100));
        assert!(!graph.dispatch_instrument_note(instance, 60, 0));
    }

    #[test]
    fn full_external_midi_queue_retains_stop_releases_until_next_block() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture has a sandbox MIDI processor");
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            unreachable!();
        };

        for channel in 0..16_u8 {
            track.record_timeline_sustain(processor, channel, true);
            track.record_timeline_note(processor, channel, 60, true);
            track.record_timeline_note(processor, channel, 60, true);
        }
        for index in 0..float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS {
            assert!(
                chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xb0, 1, (index % 128) as u8],
                })
            );
        }
        assert!(
            !chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb0, 1, 0],
            })
        );

        assert!(track.release_timeline_voices(0));
        let ledger = track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("sandbox receives timeline MIDI");
        let counts = &ledger.note_counts;
        assert_eq!(counts[60].load(Ordering::Relaxed), 2);
        assert_eq!(ledger.sustain.load(Ordering::Relaxed), u16::MAX);

        // Processing consumes the saturated block and opens the next fixed slot.
        let _ = chain.process_block_rt(128);
        assert!(!track.release_timeline_voices(0));
        assert!(
            counts
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
        assert_eq!(ledger.sustain.load(Ordering::Relaxed), 0);

        let releases = chain.queued_midi_events_for_test();
        for channel in 0..16_u8 {
            assert!(releases.contains(&float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb0 | channel, 64, 0],
            }));
            assert_eq!(
                releases
                    .iter()
                    .filter(|event| event.data == [0x80 | channel, 60, 0])
                    .count(),
                2,
                "overlapping notes need one explicit off per accepted note-on"
            );
        }
    }

    #[test]
    fn stop_releases_all_256_overlapping_foreign_notes_across_queue_blocks() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture has a sandbox MIDI processor");
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            unreachable!();
        };
        for _ in 0..256 {
            track.record_timeline_note(processor, 2, 60, true);
        }
        track.record_timeline_sustain(processor, 2, true);
        let ledger = track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("sandbox receives timeline MIDI");
        assert_eq!(
            ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed),
            256
        );

        assert!(track.release_timeline_voices(0));
        assert_eq!(ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed), 1);
        let first_block = chain.queued_midi_events_for_test();
        assert!(
            first_block.contains(&float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 0,
                data: [0xb2, 64, 0],
            })
        );
        assert_eq!(
            first_block
                .iter()
                .filter(|event| event.data == [0x82, 60, 0])
                .count(),
            float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS - 1,
            "the sustain release occupies one event slot"
        );

        let _ = chain.process_block_rt(128);
        assert!(!track.release_timeline_voices(0));
        assert_eq!(ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed), 0);
        let second_block = chain.queued_midi_events_for_test();
        assert_eq!(
            second_block
                .iter()
                .filter(|event| event.data == [0x82, 60, 0])
                .count(),
            1
        );
    }

    #[test]
    fn timeline_cc123_clears_only_its_channel_note_tracking() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = 0;
        track.record_timeline_note(processor, 2, 60, true);
        track.record_timeline_note(processor, 3, 60, true);
        track.record_timeline_controller(
            processor,
            2,
            MidiEventKind::ControlChange {
                controller: 123,
                value: 0,
            },
        );
        let counts = &track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("sandbox receives timeline MIDI")
            .note_counts;
        assert_eq!(counts[2 * 128 + 60].load(Ordering::Relaxed), 0);
        assert_eq!(counts[3 * 128 + 60].load(Ordering::Relaxed), 1);
    }

    #[test]
    fn retained_foreign_processor_keeps_note_ledger_for_stop_after_recompile() {
        let compiler = GraphCompiler::new().with_disabled_backends(DisabledPluginBackends::NONE);
        let old_project = external_midi_project("Before clip edit");
        let new_project = external_midi_project("After clip edit");
        let old_graph = compiler
            .compile(&old_project, &PlaybackMedia::new(), 1)
            .unwrap();
        let old_track = &old_graph.tracks[0];
        let processor = old_track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("fixture has retained foreign processor");
        old_track.record_timeline_sustain(processor, 2, true);
        old_track.record_timeline_note(processor, 2, 60, true);
        old_track.record_timeline_note(processor, 2, 60, true);
        let old_ledger = Arc::clone(old_track.timeline_midi_ledgers[processor].as_ref().unwrap());

        let pool = old_graph
            .builtin_processor_pool(&old_project)
            .without_builtins();
        let mut new_graph = compiler
            .compile_reusing(&new_project, &PlaybackMedia::new(), 2, &pool)
            .unwrap();
        let new_track = &mut new_graph.tracks[0];
        assert!(
            new_track.midi_notes.is_empty(),
            "the edit removed timeline notes"
        );
        new_track.midi_notes.push(CompiledMidiNote {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
            start_sample: 0,
            end_sample: 100,
            key: 60,
            velocity: 90,
            channel: 2,
            frequency_hz: 261.6256,
            muted: AtomicBool::new(false),
        });
        let new_processor = new_track
            .processors
            .iter()
            .position(|processor| {
                matches!(processor.processor, CompiledProcessorKind::SandboxGain(_))
            })
            .expect("retained foreign processor remains in new graph");
        new_track.external_midi_processors = vec![new_processor];
        new_track.live_reset_controls = vec![AtomicU8::new(0)].into_boxed_slice();
        let new_ledger = new_track.timeline_midi_ledgers[new_processor]
            .as_ref()
            .expect("foreign processor retains timeline MIDI ledger");
        assert!(Arc::ptr_eq(&old_ledger, new_ledger));
        let CompiledProcessorKind::SandboxGain(chain) =
            &new_track.processors[new_processor].processor
        else {
            unreachable!();
        };
        for index in 0..float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS {
            assert!(
                chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xb0, 1, (index % 128) as u8],
                })
            );
        }
        new_track.queue_external_midi_events_at(1, 0, true, true);
        assert!(
            new_track
                .pending_external_midi_reset
                .load(Ordering::Acquire)
        );
        assert_eq!(
            new_ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed),
            2
        );
        assert_eq!(new_ledger.sustain.load(Ordering::Relaxed), 1 << 2);

        let _ = chain.process_block_rt(128);
        new_track.queue_external_midi_events_at(2, 0, true, false);
        assert!(
            !new_track
                .pending_external_midi_reset
                .load(Ordering::Acquire)
        );
        assert_eq!(
            new_ledger.note_counts[2 * 128 + 60].load(Ordering::Relaxed),
            1
        );
        assert_eq!(new_ledger.sustain.load(Ordering::Relaxed), 0);
        let released = chain.queued_midi_events_for_test();
        assert!(released.contains(&float_plugin_sandbox::SandboxMidiEvent {
            sample_offset: 0,
            data: [0xb2, 64, 0],
        }));
        assert_eq!(
            released
                .iter()
                .filter(|event| event.data == [0x82, 60, 0])
                .count(),
            2,
            "every accepted overlapping note-on needs an explicit note-off"
        );
        let note_off_index = released
            .iter()
            .position(|event| event.data == [0x82, 60, 0])
            .unwrap();
        let chased_note_on_index = released
            .iter()
            .rposition(|event| event.data == [0x92, 60, 90])
            .unwrap();
        assert!(note_off_index < chased_note_on_index);
    }

    #[test]
    fn stop_release_budget_keeps_remaining_channel_keys_for_later_blocks() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = 0;
        for channel in 0..16_u8 {
            track.record_timeline_sustain(processor, channel, true);
            for key in 0..128_u8 {
                track.record_timeline_note(processor, channel, key, true);
            }
        }
        let ledger = track.timeline_midi_ledgers[processor]
            .as_ref()
            .expect("built-in instrument receives timeline MIDI");
        let counts = &ledger.note_counts;

        assert!(track.release_timeline_voices(0));
        assert_eq!(ledger.sustain.load(Ordering::Relaxed), 0);
        assert_eq!(
            counts
                .iter()
                .filter(|count| count.load(Ordering::Relaxed) != 0)
                .count(),
            TIMELINE_MIDI_NOTE_STATES - (STOP_RELEASE_EVENT_BUDGET - 16),
            "sustain releases consume part of the bounded per-block budget"
        );
        assert!(track.release_timeline_voices(0));
        assert!(!track.release_timeline_voices(0));
        assert!(
            counts
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
    }

    #[test]
    fn live_panic_rechases_timeline_once_even_when_external_cleanup_retries() {
        let mut graph = builtin_midi_graph();
        let track = &mut graph.tracks[0];
        let processor = track.instrument_processors[0];
        track.midi_notes.push(CompiledMidiNote {
            clip_id: float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
            start_sample: 0,
            end_sample: 100_000,
            key: 60,
            velocity: 90,
            channel: 0,
            frequency_hz: 261.6256,
            muted: AtomicBool::new(false),
        });
        track.dispatch_builtin_midi(0, true, false);
        track.processors[processor].note_on_scoped(64, 100, 0, true);
        track.request_live_reset();
        assert!(track.reset_live_midi(0));
        assert_eq!(track.last_midi_sample.load(Ordering::Acquire), i64::MIN);
        track.dispatch_builtin_midi(1, true, true);
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth");
        };
        assert_eq!(synth.active_voice_count(), 1);
        assert!(synth.has_voice_for_note(60));
        assert!(!synth.has_live_notes());
        assert!(track.reset_live_midi(0));
        assert_eq!(
            synth.active_voice_count(),
            1,
            "cleanup retries must not reset the chased timeline voice"
        );
    }

    #[test]
    fn reused_builtin_keeps_timeline_ledger_while_live_voice_is_held() {
        for keep_timeline_note in [false, true] {
            let project = builtin_midi_project();
            let compiler = GraphCompiler::default();
            let old = compiler
                .compile(&project, &PlaybackMedia::new(), 1)
                .unwrap();
            let track = &old.tracks[0];
            let processor = track.instrument_processors[0];
            track.processors[processor].note_on_scoped(64, 100, 0, true);
            track.processors[processor].note_on_scoped(60, 90, 0, false);
            track.record_timeline_note(processor, 0, 60, true);
            let ledger = track.timeline_midi_ledgers[processor].as_ref().unwrap();
            let pool = old.builtin_processor_pool(&project);
            let mut new = compiler
                .compile_reusing(&project, &PlaybackMedia::new(), 2, &pool)
                .unwrap();
            let track = &mut new.tracks[0];
            let processor = track.instrument_processors[0];
            assert!(Arc::ptr_eq(
                ledger,
                track.timeline_midi_ledgers[processor].as_ref().unwrap()
            ));
            if keep_timeline_note {
                track.midi_notes.push(CompiledMidiNote {
                    clip_id: float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
                    start_sample: 0,
                    end_sample: 100_000,
                    key: 60,
                    velocity: 90,
                    channel: 0,
                    frequency_hz: 261.6256,
                    muted: AtomicBool::new(false),
                });
            }
            track.dispatch_builtin_midi(1, true, true);
            let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor
            else {
                panic!("builtin");
            };
            let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
                panic!("synth");
            };
            for _ in 0..48_000 {
                synth.process_frame(&mut 0.0, &mut 0.0);
            }
            assert!(synth.has_live_notes());
            assert_eq!(
                synth.active_voice_count(),
                if keep_timeline_note { 2 } else { 1 }
            );
            assert_eq!(
                ledger.note_counts[60].load(Ordering::Relaxed),
                u32::from(keep_timeline_note)
            );
        }
    }

    #[test]
    fn seek_releases_timeline_voices_while_a_live_key_remains_held() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        track.processors[processor].note_on_scoped(60, 100, 0, false);
        track.record_timeline_note(processor, 0, 60, true);
        graph.apply_live_note(track.id, 0, 64, 110, 0);
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin fixture");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth fixture");
        };
        assert!(synth.set_parameter("release_ms", 1.0));
        for _ in 0..128 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        track.dispatch_builtin_midi(1000, false, true);
        let ledger = track.timeline_midi_ledgers[processor].as_ref().unwrap();
        assert_eq!(ledger.note_counts[60].load(Ordering::Relaxed), 0);
        assert_eq!(track.live_notes[64].load(Ordering::Relaxed), 1);
        assert!(!track.pending_builtin_midi_reset.load(Ordering::Acquire));
        for _ in 0..2048 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(
            !synth.has_voice_for_note(60),
            "the timeline voice must finish releasing"
        );
        assert!(
            synth.has_voice_for_note(64),
            "the live audition must stay held"
        );
    }

    #[test]
    fn seek_keeps_an_older_same_pitch_editor_audition_and_releases_only_timeline_voice() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        let instance = track.processors[processor].instance_id;
        assert!(graph.can_trigger_instrument_note(instance));
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::InstrumentNote {
                instance,
                note: 60,
                velocity: 110,
            },
        });
        track.processors[processor].note_on_scoped(60, 100, 0, false);
        track.record_timeline_note(processor, 0, 60, true);
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin fixture");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth fixture");
        };
        assert!(synth.set_parameter("release_ms", 1.0));
        for _ in 0..128 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        track.dispatch_builtin_midi(1000, false, true);
        for _ in 0..2048 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(synth.has_live_notes());
        assert_eq!(synth.active_voice_count(), 1);
        assert_eq!(
            track.timeline_midi_ledgers[processor]
                .as_ref()
                .unwrap()
                .note_counts[60]
                .load(Ordering::Relaxed),
            0
        );
        assert!(graph.can_trigger_instrument_note(instance));
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::InstrumentNote {
                instance,
                note: 60,
                velocity: 0,
            },
        });
        for _ in 0..2048 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn seek_and_loop_wrap_preserve_a_sustain_held_live_synth_voice() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        track.processors[processor].note_on_scoped(60, 100, 0, true);
        track.processors[processor].midi_event_scoped(
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
            0,
            true,
        );
        track.processors[processor].note_off_scoped(60, 0, true);

        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin fixture");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth fixture");
        };
        assert!(synth.has_live_notes(), "CC64 keeps the key-up voice held");
        assert_eq!(synth.active_voice_count(), 1);

        // A discontinuous source sample models both a seek and a loop wrap.
        track.dispatch_builtin_midi(1_000, false, true);
        track.dispatch_builtin_midi(0, false, true);
        assert!(synth.has_live_notes());
        assert_eq!(synth.active_voice_count(), 1);
        assert!(
            !track.pending_builtin_midi_reset.load(Ordering::Acquire),
            "a live sustain-held voice must not queue an instrument reset"
        );

        track.processors[processor].midi_event_scoped(
            MidiEventKind::ControlChange {
                controller: 64,
                value: 0,
            },
            0,
            true,
        );
        assert!(!synth.has_live_notes());
        track.dispatch_builtin_midi(1_000, false, true);
        assert_eq!(synth.active_voice_count(), 0);
    }

    #[test]
    fn timeline_pedal_release_preserves_live_sustain_owner() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.instrument_processors[0];
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0xb0,
                data1: 64,
                data2: 127,
            },
        });
        track.processors[processor].note_on_scoped(60, 100, 0, true);
        track.processors[processor].note_off_scoped(60, 0, true);
        track.processors[processor].midi_event_scoped(
            MidiEventKind::ControlChange {
                controller: 64,
                value: 127,
            },
            0,
            false,
        );
        track.record_timeline_sustain(processor, 0, true);
        track.processors[processor].note_on_scoped(64, 100, 0, false);
        track.processors[processor].note_off_scoped(64, 0, false);
        assert!(!track.release_timeline_voices(0));
        let CompiledProcessorKind::BuiltIn(plugin) = &track.processors[processor].processor else {
            panic!("builtin");
        };
        let RtPluginProcessor::Synth(synth) = plugin.as_ref() else {
            panic!("synth");
        };
        for _ in 0..48_000 {
            synth.process_frame(&mut 0.0, &mut 0.0);
        }
        assert!(synth.has_live_notes());
        assert_eq!(
            synth.active_voice_count(),
            1,
            "timeline pedal-up releases only timeline-owned voice"
        );
        track.dispatch_builtin_midi(1_000, true, true);
        assert!(synth.has_live_notes());
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0xb0,
                data1: 64,
                data2: 0,
            },
        });
        assert!(!synth.has_live_notes());
    }

    #[test]
    fn live_note_ledger_clears_after_final_matching_channel_release() {
        let graph = builtin_midi_graph();
        let track = &graph.tracks[0];
        for status in [0x99, 0x99, 0x89] {
            graph.apply_event(BlockEvent {
                sample_offset: 0,
                event: RtEvent::MidiChannelMessage {
                    track: track.id,
                    status,
                    data1: 60,
                    data2: 100,
                },
            });
        }
        assert_eq!(track.live_notes[9 * 128 + 60].load(Ordering::Relaxed), 1);
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0x90,
                data1: 60,
                data2: 0,
            },
        });
        assert_eq!(track.live_notes[9 * 128 + 60].load(Ordering::Relaxed), 1);
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::MidiChannelMessage {
                track: track.id,
                status: 0x89,
                data1: 60,
                data2: 0,
            },
        });
        assert!(
            track
                .live_notes
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
    }

    #[test]
    fn monitor_reset_drains_stale_notes_even_when_event_queue_is_full() {
        let graph = builtin_midi_graph();
        let track = graph.tracks[0].id;
        graph.apply_live_note(track, 0, 60, 110, 0);
        let (mut sender, mut receiver) = crate::event::event_queue(1);
        sender
            .send(
                128,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::NoteOn {
                        track,
                        key: 61,
                        velocity: 110,
                    },
                },
            )
            .unwrap();
        assert!(
            sender
                .send(
                    128,
                    BlockEvent {
                        sample_offset: 0,
                        event: RtEvent::NoteOff { track, key: 60 }
                    }
                )
                .is_err()
        );
        assert!(graph.request_live_midi_reset(track));
        graph.set_timeline_idle(true);
        let mut output = [0.0; 256];
        graph.render_block(
            0,
            &mut output,
            &mut receiver,
            TransportRenderContext {
                playing: false,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 0,
                transport_epoch: 0,
            },
        );
        assert!(output.iter().all(|sample| *sample == 0.0));
        assert!(
            graph.tracks[0]
                .live_notes
                .iter()
                .all(|count| count.load(Ordering::Relaxed) == 0)
        );
        assert_eq!(graph.tracks[0].live_midi_reset.load(Ordering::Acquire), 0);
        graph.apply_live_note(track, 0, 62, 110, 0);
        graph.render_block(
            0,
            &mut output,
            &mut receiver,
            TransportRenderContext {
                playing: false,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 0,
                transport_epoch: 0,
            },
        );
        assert!(output.iter().any(|sample| sample.abs() > 1.0e-6));
    }

    #[test]
    fn live_program_and_controllers_keep_external_midi_channel() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.external_midi_processors[0];
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            panic!("sandbox fixture");
        };
        for (status, data1, data2) in [(0xc9, 7, 0), (0xb9, 64, 127), (0xe9, 4, 65)] {
            graph.apply_event(BlockEvent {
                sample_offset: 3,
                event: RtEvent::MidiChannelMessage {
                    track: track.id,
                    status,
                    data1,
                    data2,
                },
            });
        }
        let events = chain.queued_midi_events_for_test();
        for data in [
            [0xb9, 101, 0],
            [0xb9, 100, 0],
            [0xb9, 6, 2],
            [0xb9, 38, 0],
            [0xb9, 101, 127],
            [0xb9, 100, 127],
        ] {
            assert!(events.contains(&float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 3,
                data
            }));
        }
        for data in [[0xc9, 7, 0], [0xb9, 64, 127], [0xe9, 4, 65]] {
            assert!(events.contains(&float_plugin_sandbox::SandboxMidiEvent {
                sample_offset: 3,
                data
            }));
        }
    }

    #[test]
    fn external_playback_chase_queues_pitch_bend_range_rpn() {
        let mut graph = external_midi_graph();
        let track = &mut graph.tracks[0];
        track.pitch_bend_range = 12;
        track.queue_external_midi_events_at(0, 0, false, true);
        let processor = track.external_midi_processors[0];
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            panic!("sandbox fixture")
        };
        let events = chain.queued_midi_events_for_test();
        let bytes: Vec<_> = events.iter().map(|event| event.data).collect();
        let sequence = [
            [0xb0, 101, 0],
            [0xb0, 100, 0],
            [0xb0, 6, 12],
            [0xb0, 38, 0],
            [0xb0, 101, 127],
            [0xb0, 100, 127],
        ];
        assert!(
            bytes
                .windows(sequence.len())
                .any(|window| window == sequence)
        );
    }

    #[test]
    fn stopped_range_update_retries_after_a_full_external_queue() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.external_midi_processors[0];
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            panic!("sandbox fixture")
        };
        for _ in 0..float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS {
            assert!(
                chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xb0, 1, 0]
                })
            );
        }
        track.initialize_pitch_bend_range(0);
        assert!(track.pending_pitch_bend_range.load(Ordering::Acquire));
        let _ = chain.process_block_rt(128);
        track.initialize_pitch_bend_range(0);
        assert!(!track.pending_pitch_bend_range.load(Ordering::Acquire));
        assert!(
            chain
                .queued_midi_events_for_test()
                .iter()
                .any(|event| event.data == [0xb0, 6, 2])
        );
    }

    #[test]
    fn playback_range_chase_retries_after_a_full_external_queue() {
        let graph = external_midi_graph();
        let track = &graph.tracks[0];
        let processor = track.external_midi_processors[0];
        let CompiledProcessorKind::SandboxGain(chain) = &track.processors[processor].processor
        else {
            panic!("sandbox fixture")
        };
        for _ in 0..float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS {
            assert!(
                chain.push_midi_event(float_plugin_sandbox::SandboxMidiEvent {
                    sample_offset: 0,
                    data: [0xb0, 1, 0]
                })
            );
        }
        track.queue_external_midi_events_at(0, 0, false, true);
        assert!(track.pending_pitch_bend_range.load(Ordering::Acquire));
        let _ = chain.process_block_rt(128);
        track.initialize_pitch_bend_range(0);
        assert!(!track.pending_pitch_bend_range.load(Ordering::Acquire));
        assert!(
            chain
                .queued_midi_events_for_test()
                .iter()
                .any(|event| event.data == [0xb0, 6, 2])
        );
    }

    #[test]
    fn rt_note_on_is_audible_while_transport_is_stopped() {
        let graph = builtin_midi_graph();
        let track = graph.tracks[0].id;
        let (mut sender, mut receiver) = crate::event::event_queue(8);
        sender
            .send(
                256,
                crate::event::BlockEvent {
                    sample_offset: 0,
                    event: crate::event::RtEvent::NoteOn {
                        track,
                        key: 60,
                        velocity: 110,
                    },
                },
            )
            .unwrap();
        let mut output = [0.0_f32; 512];
        graph.render_block(
            0,
            &mut output,
            &mut receiver,
            TransportRenderContext {
                playing: false,
                recording: false,
                loop_enabled: false,
                loop_start: 0,
                loop_end: 0,
                timeline_epoch: 0,
                transport_epoch: 0,
            },
        );
        assert!(output.iter().any(|sample| sample.abs() > 1.0e-6));
    }
}

#[cfg(test)]
mod mix_parameter_update_tests {
    use super::*;
    use float_core::Track;

    fn project(tracks: Vec<Track>) -> Project {
        let sample_rate = 48_000;
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x995)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        Project::new(meta, tracks, float_core::MixerState::default(), Vec::new()).unwrap()
    }

    fn track(id: TrackId, volume: f64) -> Track {
        Track::from_parts(
            id,
            TrackKind::Audio,
            "Audio",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            float_core::TrackMixState {
                volume: float_core::Db::new(volume).unwrap(),
                pan: float_core::Pan::CENTER,
                mute: false,
                solo: false,
            },
        )
    }

    #[test]
    fn mix_update_preflights_shape_and_keeps_the_click_free_gain_ramp() {
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x996));
        let original = project(vec![track(track_id, 0.0)]);
        let changed_mix = project(vec![track(track_id, -4.0)]);
        let graph = GraphCompiler::default()
            .compile(&original, &PlaybackMedia::new(), 1)
            .unwrap();
        let parameter_revision = graph.parameter_revision();

        assert!(graph.can_update_mix_parameters(&changed_mix));
        assert!(graph.update_mix_parameters(&changed_mix));
        assert_eq!(
            graph.tracks[0].gain_db_bits.load(Ordering::Acquire),
            (-4.0_f64).to_bits()
        );
        assert_eq!(
            graph.tracks[0].mix_ramp_remaining.load(Ordering::Acquire),
            mix_ramp_samples(48_000)
        );
        assert_eq!(graph.parameter_revision(), parameter_revision + 1);

        let wrong_shape = project(vec![
            track(track_id, -8.0),
            track(TrackId::from_uuid(uuid::Uuid::from_u128(0x997)), 0.0),
        ]);
        assert!(!graph.can_update_mix_parameters(&wrong_shape));
        assert!(!graph.update_mix_parameters(&wrong_shape));
        assert_eq!(
            graph.tracks[0].gain_db_bits.load(Ordering::Acquire),
            (-4.0_f64).to_bits(),
            "failed preflight must not partially change the live graph"
        );
    }
}

#[cfg(test)]
mod offline_streaming_media_tests {
    use super::*;
    use float_core::{
        AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
        MediaAsset, MediaStorageMode, ProjectId, SampleTime, TempoMap, TimeSignature, Track,
        TrackId, TrackKind, TrackMixState,
    };
    use std::time::{Duration, Instant};

    #[test]
    fn offline_audio_clip_matches_resident_media_after_streaming_ring_seek() {
        const SAMPLE_RATE: u32 = 48_000;
        const SOURCE_FRAMES: usize = 65_536;
        const SEEK_FRAME: u64 = 32_768;
        const RENDER_START: u64 = 512;
        const RENDER_FRAMES: usize = 128;

        let source = (0..SOURCE_FRAMES)
            .map(|frame| 0.1 + frame as f32 / SOURCE_FRAMES as f32 * 0.5)
            .collect::<Vec<_>>();
        let temp = tempfile::tempdir().unwrap();
        let proxy_path = temp.path().join("source.wav");
        let mut writer = hound::WavWriter::create(
            &proxy_path,
            hound::WavSpec {
                channels: 1,
                sample_rate: SAMPLE_RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for sample in &source {
            writer.write_sample(*sample).unwrap();
        }
        writer.finalize().unwrap();

        let media_id = float_core::MediaId::from_uuid(uuid::Uuid::from_u128(0xfeed));
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0xbeef)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(SOURCE_FRAMES as i64).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(
                    media_id,
                    SampleTime::ZERO,
                    SOURCE_FRAMES as i64,
                    float_core::StretchMode::None,
                )
                .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xcafe));
        let track = Track::with_clips(
            track_id,
            TrackKind::Audio,
            "Streaming source",
            vec![clip],
            TrackMixState::default(),
        );
        let meta = float_core::ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xabcd)),
            SAMPLE_RATE,
            TempoMap::constant(SAMPLE_RATE, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![track],
            float_core::MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/source.wav",
                "fixture",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();

        let streaming = float_media::MediaBuffer::from_streaming(
            float_media::StreamingProxy::open(&proxy_path, 256).unwrap(),
        );
        let first_clip = streaming.cursor(1_024, false).unwrap();
        let distant_clip = streaming.cursor(12_288, true).unwrap();
        assert_eq!(
            first_clip.sample_at(1_024, 0),
            source[1_024],
            "forward clip starts from its own prefetched window"
        );
        assert_eq!(
            distant_clip.sample_at(12_288, 0),
            source[12_288],
            "reverse clip starts from its own end window"
        );
        let resident =
            float_media::MediaBuffer::new(std::sync::Arc::<[f32]>::from(source), 1, SAMPLE_RATE)
                .unwrap();
        let compiler = GraphCompiler::new();
        let streaming_graph = compiler
            .compile(
                &project,
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                1,
            )
            .unwrap();
        let resident_graph = compiler
            .compile(&project, &PlaybackMedia::from([(media_id, resident)]), 2)
            .unwrap();

        // Move the read-ahead window away from the render cursor and wait until
        // that sparse request is known to be resident. The worker is then in its
        // normal 2 ms sleep interval, making the rewind miss reproducible.
        let seek_sample = streaming.samples()[SEEK_FRAME as usize];
        let deadline = Instant::now() + Duration::from_secs(2);
        while streaming.sample_at(SEEK_FRAME as usize, 0) != seek_sample {
            assert!(
                Instant::now() < deadline,
                "read-ahead worker did not reach seek frame"
            );
            std::thread::yield_now();
        }
        let underruns_before = streaming.underruns();

        let mut actual = vec![0.0; RENDER_FRAMES * 2];
        let mut expected = vec![0.0; RENDER_FRAMES * 2];
        streaming_graph
            .render_offline_block_checked(RENDER_START, &mut actual)
            .unwrap();
        resident_graph
            .render_offline_block_checked(RENDER_START, &mut expected)
            .unwrap();
        let underrun_delta = streaming.underruns().saturating_sub(underruns_before);
        let first_difference = actual
            .iter()
            .zip(&expected)
            .position(|(actual, expected)| actual.to_bits() != expected.to_bits());
        eprintln!(
            "offline streaming repro: underrun_delta={underrun_delta}, first_difference={first_difference:?}"
        );

        assert_eq!(actual, expected, "offline audio must match resident media");
        assert_eq!(
            underrun_delta, 0,
            "offline reads must bypass the RT read-ahead ring"
        );

        // Prime the actual clip-local cursor beyond the usual 16K window, then
        // publish a structurally rebuilt graph at the next callback boundary.
        let cursor = streaming_graph.tracks[0].clips[0].cursor.as_ref().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while cursor.sample_at(SEEK_FRAME as usize, 0) != seek_sample {
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
        let (_, mut receiver) = crate::event_queue(8);
        let transport = crate::TransportRenderContext {
            playing: true,
            recording: false,
            loop_enabled: false,
            loop_start: 0,
            loop_end: 0,
            timeline_epoch: 0,
            transport_epoch: 0,
        };
        let mut block = [0.0_f32; 256];
        streaming_graph.render_block(SEEK_FRAME, &mut block, &mut receiver, transport);
        let mut pool = streaming_graph.builtin_processor_pool(&project);
        let rebuilt = compiler
            .compile_reusing(
                &project,
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                2,
                &pool,
            )
            .unwrap();
        let before = streaming.underruns();
        rebuilt.render_block(SEEK_FRAME + 128, &mut block, &mut receiver, transport);
        assert!(block.iter().all(|sample| *sample > 0.0));
        assert_eq!(
            streaming.underruns(),
            before,
            "rebuild must reuse the active clip window"
        );

        // If the old reader cannot be reused, initialize from the active playhead.
        pool.clip_readers.clear();
        let replacement = compiler
            .compile_reusing(
                &project,
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                3,
                &pool,
            )
            .unwrap();
        assert_eq!(
            replacement.tracks[0].clips[0]
                .cursor
                .as_ref()
                .unwrap()
                .sample_at(SEEK_FRAME as usize + 128, 0),
            streaming.samples()[SEEK_FRAME as usize + 128]
        );

        let clip_id = project.tracks()[0].clips()[0].id;
        let mut bus = float_core::CommandBus::new(project.clone());
        bus.apply_batch(
            float_core::Batch::new(
                "Pitch",
                vec![float_core::Command::SetClipPitch(
                    float_core::SetClipPitch {
                        clip: clip_id,
                        semitones: 3.0,
                    },
                )],
            ),
            float_core::ApplyContext::execute(
                float_core::Actor::User,
                float_core::Timestamp::new(1),
                float_core::CommandPolicy::for_level(float_core::PermissionLevel::ExecuteSafe, 8),
            ),
        )
        .unwrap();
        let transformed = compiler
            .compile_reusing(
                bus.project(),
                &PlaybackMedia::from([(media_id, streaming.clone())]),
                4,
                &pool,
            )
            .unwrap();
        assert!(transformed.tracks[0].clips[0].precompiled.is_some());
        assert!(
            transformed.tracks[0].clips[0].cursor.is_none(),
            "precompiled audio must not allocate another read-ahead window"
        );
    }
}

#[cfg(test)]
mod audio_v2_m0_send_pdc_regression {
    use super::*;
    use float_core::{
        AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
        EffectInstance, MediaAsset, MediaId, MediaStorageMode, PluginBackendKind, PluginId,
        ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode, Track, TrackMixState,
    };

    #[test]
    fn ordinary_send_aligns_zero_latency_source_with_delayed_bus_input() {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa201));
        let clip_for = |track: TrackId| {
            Clip::new(
                ClipId::from_uuid(track.as_uuid()),
                ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                ClipExtent::samples(256).unwrap(),
                ClipContent::Audio(
                    AudioClipContent::new(media_id, SampleTime::ZERO, 256, StretchMode::None)
                        .unwrap(),
                ),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap()
        };
        let delayed_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa202));
        let direct_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa203));
        let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa204));
        let mut limiter = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xa205)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.limiter".into(),
            },
            "lookahead",
            0,
        );
        limiter.set_param("lookahead_ms".into(), 2.0);
        limiter.set_param("ceiling_db".into(), 0.0);
        let delayed = Track::from_parts(
            delayed_id,
            TrackKind::Audio,
            "Delayed path",
            vec![clip_for(delayed_id)],
            vec![limiter],
            Vec::new(),
            TrackMixState::default(),
        );
        let direct = Track::with_clips(
            direct_id,
            TrackKind::Audio,
            "Direct path",
            vec![clip_for(direct_id)],
            TrackMixState::default(),
        );
        let bus = Track::new(bus_id, TrackKind::Bus, "Sum");
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa206)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![delayed, direct, bus],
            float_core::MixerState::with_sends(
                None,
                vec![
                    SendRoute {
                        source: delayed_id,
                        destination: bus_id,
                        gain: Db::UNITY,
                        enabled: true,
                        pre_fader: false,
                        source_output: None,
                        destination_input: None,
                    },
                    SendRoute {
                        source: direct_id,
                        destination: bus_id,
                        gain: Db::UNITY,
                        enabled: true,
                        pre_fader: false,
                        source_output: None,
                        destination_input: None,
                    },
                ],
            ),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/send-pdc.wav",
                "send-pdc-fixture",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(
                Arc::<[f32]>::from(
                    (0..256)
                        .map(|frame| if frame == 0 { 0.5 } else { 0.0 })
                        .collect::<Vec<_>>(),
                ),
                1,
                sample_rate,
            )
            .unwrap(),
        )]);
        let graph = GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();
        let delayed_index = graph
            .tracks
            .iter()
            .position(|track| track.id == delayed_id)
            .unwrap();
        let processor = &graph.tracks[delayed_index].processors[0];
        let original_latency = processor.latency_samples();
        processor.latency_samples.store(65_536, Ordering::Release);
        graph.resolve_pdc_checked().unwrap();
        let direct_index = graph
            .tracks
            .iter()
            .position(|track| track.id == direct_id)
            .unwrap();
        assert_eq!(graph.tracks[direct_index].main_output_delay.delay(), 65_536);
        processor
            .latency_samples
            .store(original_latency, Ordering::Release);
        graph.resolve_pdc_checked().unwrap();
        assert_eq!(graph.last_pdc_failure(), None);
        let before_inputs = graph
            .tracks
            .iter()
            .map(|track| track.input_lag.load(Ordering::Acquire))
            .collect::<Vec<_>>();
        let before_outputs = graph
            .latency_plan
            .output_lags
            .iter()
            .map(|lag| lag.load(Ordering::Acquire))
            .collect::<Vec<_>>();
        let before_chains = graph
            .tracks
            .iter()
            .map(|track| track.chain_latency.load(Ordering::Acquire))
            .collect::<Vec<_>>();
        let before_main = graph
            .tracks
            .iter()
            .map(|track| track.main_output_delay.delay())
            .collect::<Vec<_>>();
        let before_sends = graph
            .sends
            .iter()
            .map(|send| send.delay.delay())
            .collect::<Vec<_>>();
        let before_routes = graph
            .port_routes
            .iter()
            .map(|route| route.delay.delay())
            .collect::<Vec<_>>();
        processor.latency_samples.store(65_537, Ordering::Release);
        assert!(matches!(
            graph.resolve_pdc_checked(),
            Err(GraphCompileError::PdcCapacityExceeded {
                required_frames: 65_537,
                capacity_frames: 65_536,
            })
        ));
        assert_eq!(
            graph.last_pdc_failure(),
            Some(GraphCompileError::PdcCapacityExceeded {
                required_frames: 65_537,
                capacity_frames: 65_536,
            })
        );
        graph.resolve_pdc();
        assert_eq!(graph.render_audit().endpoint_lag_frames, None);
        assert_eq!(
            graph.last_pdc_failure(),
            Some(GraphCompileError::PdcCapacityExceeded {
                required_frames: 65_537,
                capacity_frames: 65_536,
            }),
            "the void compatibility wrapper must keep failed admission observable"
        );
        assert_eq!(
            graph
                .tracks
                .iter()
                .map(|track| track.input_lag.load(Ordering::Acquire))
                .collect::<Vec<_>>(),
            before_inputs
        );
        assert_eq!(
            graph
                .latency_plan
                .output_lags
                .iter()
                .map(|lag| lag.load(Ordering::Acquire))
                .collect::<Vec<_>>(),
            before_outputs
        );
        assert_eq!(
            graph
                .tracks
                .iter()
                .map(|track| track.chain_latency.load(Ordering::Acquire))
                .collect::<Vec<_>>(),
            before_chains
        );
        assert_eq!(
            graph
                .tracks
                .iter()
                .map(|track| track.main_output_delay.delay())
                .collect::<Vec<_>>(),
            before_main
        );
        assert_eq!(
            graph
                .sends
                .iter()
                .map(|send| send.delay.delay())
                .collect::<Vec<_>>(),
            before_sends
        );
        assert_eq!(
            graph
                .port_routes
                .iter()
                .map(|route| route.delay.delay())
                .collect::<Vec<_>>(),
            before_routes
        );
        processor
            .latency_samples
            .store(original_latency, Ordering::Release);
        graph.resolve_pdc_checked().unwrap();
        assert!(
            graph
                .track_output_scratch
                .iter()
                .all(|scratch| scratch.len() == graph.buffer_plan.frames_per_track)
        );
        assert!(graph.buffer_plan.frames_per_track < MAX_HOSTED_BLOCK_FRAMES * 16);
        let bus_index = graph
            .tracks
            .iter()
            .position(|track| track.id == bus_id)
            .unwrap();
        let mut output = vec![0.0; 512];
        graph
            .render_offline_block_checked_with_target(0, &mut output, Some(bus_index))
            .unwrap();
        let first_audible = output
            .as_chunks::<2>()
            .0
            .iter()
            .position(|frame| frame[0].abs() > 1.0e-6);
        assert_eq!(
            first_audible,
            Some(96),
            "both ordinary sends must arrive at the Bus on the same frame"
        );
    }

    #[test]
    fn ordinary_send_chain_does_not_add_global_latency_to_every_source() {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa211));
        let clip_for = |track: TrackId| {
            Clip::new(
                ClipId::from_uuid(track.as_uuid()),
                ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                ClipExtent::samples(512).unwrap(),
                ClipContent::Audio(
                    AudioClipContent::new(media_id, SampleTime::ZERO, 512, StretchMode::None)
                        .unwrap(),
                ),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap()
        };
        let limiter = |instance, slot: &str| {
            let mut effect = EffectInstance::new(
                InstanceId::from_uuid(uuid::Uuid::from_u128(instance)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.limiter".into(),
                },
                slot,
                0,
            );
            effect.set_param("lookahead_ms".into(), 2.0);
            effect.set_param("ceiling_db".into(), 0.0);
            effect
        };
        let send_source_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa212));
        let reference_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa213));
        let first_bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa214));
        let output_bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa215));
        let send_source = Track::with_clips(
            send_source_id,
            TrackKind::Audio,
            "Send source",
            vec![clip_for(send_source_id)],
            TrackMixState {
                mute: true,
                ..TrackMixState::default()
            },
        );
        let reference = Track::from_parts(
            reference_id,
            TrackKind::Audio,
            "192 frame reference",
            vec![clip_for(reference_id)],
            vec![limiter(0xa216, "first"), limiter(0xa217, "second")],
            Vec::new(),
            TrackMixState::default(),
        );
        let first_bus = Track::from_parts(
            first_bus_id,
            TrackKind::Bus,
            "First bus",
            Vec::new(),
            vec![limiter(0xa218, "bus first")],
            Vec::new(),
            TrackMixState::default(),
        );
        let output_bus = Track::from_parts(
            output_bus_id,
            TrackKind::Bus,
            "Output bus",
            Vec::new(),
            vec![limiter(0xa219, "bus second")],
            Vec::new(),
            TrackMixState::default(),
        );
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa21a)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![send_source, reference, first_bus, output_bus],
            float_core::MixerState::with_sends(
                None,
                vec![
                    SendRoute {
                        source: send_source_id,
                        destination: first_bus_id,
                        gain: Db::UNITY,
                        enabled: true,
                        pre_fader: true,
                        source_output: None,
                        destination_input: None,
                    },
                    SendRoute {
                        source: first_bus_id,
                        destination: output_bus_id,
                        gain: Db::UNITY,
                        enabled: true,
                        pre_fader: false,
                        source_output: None,
                        destination_input: None,
                    },
                ],
            ),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/send-chain.wav",
                "send-chain",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(
                Arc::<[f32]>::from(
                    (0..512)
                        .map(|frame| if frame == 0 { 0.5 } else { 0.0 })
                        .collect::<Vec<_>>(),
                ),
                1,
                sample_rate,
            )
            .unwrap(),
        )]);
        let graph = GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();
        let output_index = graph
            .tracks
            .iter()
            .position(|track| track.id == output_bus_id)
            .unwrap();
        let mut output = vec![0.0; 1_024];
        graph
            .render_offline_block_checked_with_target(0, &mut output, Some(output_index))
            .unwrap();
        let first_audible = output
            .as_chunks::<2>()
            .0
            .iter()
            .position(|frame| frame[0].abs() > 1.0e-6);
        assert_eq!(
            first_audible,
            Some(192),
            "Bus-to-Bus send path must preserve the declared 192-frame content time"
        );
    }

    #[test]
    fn master_latency_is_applied_once_after_non_master_send_alignment() {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa22a));
        let source_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa22b));
        let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa22c));
        let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa22d));
        let limiter = |id, slot: &str, lookahead_ms| {
            let mut effect = EffectInstance::new(
                InstanceId::from_uuid(uuid::Uuid::from_u128(id)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.limiter".into(),
                },
                slot,
                0,
            );
            effect.set_param("lookahead_ms".into(), lookahead_ms);
            effect.set_param("ceiling_db".into(), 0.0);
            effect
        };
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0xa22e)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(1024).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, 1024, StretchMode::None).unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let source = Track::from_parts(
            source_id,
            TrackKind::Audio,
            "Send source",
            vec![clip],
            vec![limiter(0xa232, "source lookahead", 2.0)],
            Vec::new(),
            TrackMixState {
                mute: true,
                ..TrackMixState::default()
            },
        );
        let bus = Track::from_parts(
            bus_id,
            TrackKind::Bus,
            "Bus",
            Vec::new(),
            vec![limiter(0xa22f, "bus lookahead", 2.0)],
            Vec::new(),
            TrackMixState::default(),
        );
        let master = Track::from_parts(
            master_id,
            TrackKind::Master,
            "Master",
            Vec::new(),
            vec![limiter(0xa230, "master lookahead", 5.333333)],
            Vec::new(),
            TrackMixState::default(),
        );
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa231)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![source, bus, master],
            float_core::MixerState::with_sends(
                Some(master_id),
                vec![SendRoute {
                    source: source_id,
                    destination: bus_id,
                    gain: Db::UNITY,
                    enabled: true,
                    pre_fader: true,
                    source_output: None,
                    destination_input: None,
                }],
            ),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/master-latency.wav",
                "master-latency",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(
                Arc::<[f32]>::from(
                    (0..1024)
                        .map(|frame| match frame {
                            0 => 0.25,
                            1 => f32::NAN,
                            _ => 0.0,
                        })
                        .collect::<Vec<_>>(),
                ),
                1,
                sample_rate,
            )
            .unwrap(),
        )]);
        let graph = GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();
        let audit = graph.render_audit();
        assert_eq!(audit.endpoint_lag_frames, Some(448));
        assert_eq!(audit.generation, 1);
        assert_eq!(audit.sample_rate, sample_rate);
        assert!(audit.latency_plan_bytes.starts_with(b"{\"edge_delays\""));
        let mut output = vec![0.0; 2048];
        graph.render_offline_block_checked(0, &mut output).unwrap();
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert!(
            graph
                .render_audit()
                .nonfinite_samples_before_sanitization
                .unwrap()
                > 0
        );
        assert_eq!(audit.plugin_fallback_blocks, Some(0));
        assert_eq!(audit.dropped_events, Some(0));
        let same_plan = GraphCompiler::default()
            .compile(&project, &media, 2)
            .unwrap()
            .render_audit();
        assert_ne!(audit.generation, same_plan.generation);
        assert_eq!(audit.latency_plan_hash, same_plan.latency_plan_hash);
        assert!(!graph.inject_reported_latency_for_test(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xa230)),
            300,
        ));
        assert_ne!(
            audit.latency_plan_hash,
            graph.render_audit().latency_plan_hash
        );
        let frames = output
            .as_chunks::<2>()
            .0
            .iter()
            .map(|frame| frame[0])
            .collect::<Vec<_>>();
        let energy_frame = frames.iter().position(|sample| sample.abs() > 1.0e-6);
        assert_eq!(
            energy_frame,
            Some(448),
            "192 branch frames + 256 master frames"
        );
        assert!(
            frames[448].abs() > 0.1,
            "the delayed impulse must retain signal amplitude"
        );
        assert!(frames[..448].iter().all(|sample| sample.abs() <= 1.0e-6));
    }

    #[test]
    fn bypassed_processor_keeps_its_declared_latency_in_the_compiled_plan() {
        let sample_rate = 48_000;
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa221));
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa224));
        let mut limiter = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xa222)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.limiter".into(),
            },
            "lookahead",
            0,
        );
        limiter.set_param("lookahead_ms".into(), 2.0);
        limiter.set_param("ceiling_db".into(), 0.0);
        let mut serialized = serde_json::to_value(&limiter).unwrap();
        serialized["enabled"] = serde_json::Value::Bool(false);
        let bypassed: EffectInstance = serde_json::from_value(serialized).unwrap();
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Bypassed lookahead",
            vec![
                Clip::new(
                    ClipId::from_uuid(uuid::Uuid::from_u128(0xa225)),
                    ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    ClipExtent::samples(256).unwrap(),
                    ClipContent::Audio(
                        AudioClipContent::new(media_id, SampleTime::ZERO, 256, StretchMode::None)
                            .unwrap(),
                    ),
                    ClipFades::default(),
                    Db::UNITY,
                )
                .unwrap(),
            ],
            vec![bypassed],
            Vec::new(),
            TrackMixState::default(),
        );
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa223)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![track],
            float_core::MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/bypassed-lookahead.wav",
                "bypassed-lookahead",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(
                Arc::<[f32]>::from(
                    (0..256)
                        .map(|frame| if frame == 0 { 0.25 } else { 0.0 })
                        .collect::<Vec<_>>(),
                ),
                1,
                sample_rate,
            )
            .unwrap(),
        )]);
        let graph = GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();

        assert_eq!(
            graph.tracks[0].chain_latency.load(Ordering::Acquire),
            96,
            "bypass must retain the processor's dry-path latency"
        );
        let mut output = vec![0.0; 512];
        graph.render_offline_block_checked(0, &mut output).unwrap();
        let frames = output
            .as_chunks::<2>()
            .0
            .iter()
            .map(|frame| frame[0])
            .collect::<Vec<_>>();
        assert_eq!(
            frames.iter().position(|sample| sample.abs() > 1.0e-6),
            Some(96),
            "bypassed dry output must follow its declared 96-frame latency"
        );
        assert!(frames[96].abs() > 0.2);
    }
}

#[cfg(test)]
mod audio_v2_semantic_production_profile {
    use super::*;
    use float_core::{
        AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement, Db,
        EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState, PluginBackendKind,
        PluginId, ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode, Track, TrackMixState,
    };

    fn limiter(instance: u128, lookahead_frames: u32) -> EffectInstance {
        let mut effect = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(instance)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.limiter".into(),
            },
            format!("limiter-{instance}"),
            0,
        );
        effect.set_param(
            "lookahead_ms".into(),
            f64::from(lookahead_frames) * 1000.0 / 48_000.0,
        );
        effect.set_param("ceiling_db".into(), 0.0);
        effect
    }

    fn production_fixture(bypass: bool) -> (Project, PlaybackMedia, TrackId, TrackId, TrackId) {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xb001));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb002));
        let dry_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb003));
        let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb004));
        let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xb005));
        let clip = |id: TrackId| {
            Clip::new(
                ClipId::from_uuid(id.as_uuid()),
                ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                ClipExtent::samples(1024).unwrap(),
                ClipContent::Audio(
                    AudioClipContent::new(media_id, SampleTime::ZERO, 1024, StretchMode::None)
                        .unwrap(),
                ),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap()
        };
        let mut a_limiter = limiter(0xb006, 128);
        if bypass {
            let mut value = serde_json::to_value(a_limiter).unwrap();
            value["enabled"] = serde_json::Value::Bool(false);
            a_limiter = serde_json::from_value(value).unwrap();
        }
        let a = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "A",
            vec![clip(track_id)],
            vec![a_limiter],
            Vec::new(),
            TrackMixState::default(),
        );
        let dry = Track::with_clips(
            dry_id,
            TrackKind::Audio,
            "dry B",
            vec![clip(dry_id)],
            TrackMixState::default(),
        );
        let bus = Track::from_parts(
            bus_id,
            TrackKind::Bus,
            "Bus",
            Vec::new(),
            vec![limiter(0xb007, 64)],
            Vec::new(),
            TrackMixState::default(),
        );
        let master = Track::from_parts(
            master_id,
            TrackKind::Master,
            "Master",
            Vec::new(),
            vec![limiter(0xb008, 256)],
            Vec::new(),
            TrackMixState::default(),
        );
        let sends = vec![(track_id, bus_id), (bus_id, master_id), (dry_id, master_id)]
            .into_iter()
            .map(|(source, destination)| SendRoute {
                source,
                destination,
                gain: Db::UNITY,
                enabled: true,
                pre_fader: false,
                source_output: None,
                destination_input: None,
            })
            .collect();
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xb009)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![a, dry, bus, master],
            MixerState::with_sends(Some(master_id), sends),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/semantic-production.wav",
                "semantic-production",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let mut samples = vec![0.0; 2048];
        samples[0] = 0.25;
        samples[1] = -0.125;
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(Arc::<[f32]>::from(samples), 2, sample_rate).unwrap(),
        )]);
        (project, media, track_id, dry_id, bus_id)
    }

    #[test]
    fn strict_profile_rejects_track_parameter_event_before_mutating_the_frozen_mix() {
        let (project, media, a, _, _) = production_fixture(false);
        let graph = GraphCompiler::new()
            .with_strict_supported_profile()
            .compile(&project, &media, 98)
            .unwrap();
        let track = graph.tracks.iter().find(|track| track.id == a).unwrap();
        let before = track.gain_db_bits.load(Ordering::Acquire);
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::SetParam {
                track: a,
                parameter: RtTrackParameter::GainDb,
                value: -6.0,
                write: None,
            },
        });
        assert_eq!(
            track.gain_db_bits.load(Ordering::Acquire),
            before,
            "static semantic mix must not be mutated by an accepted RT event"
        );
        assert_eq!(graph.static_rebuild_required_event_count(), 1);
        assert!(graph.validate_publication_contract().is_ok());
    }

    #[test]
    fn strict_profile_compiles_semantic_latency_into_actual_pdc_and_impulse_render() {
        let (project, media, a, _dry, bus) = production_fixture(false);
        let graph = GraphCompiler::new()
            .with_strict_supported_profile()
            .compile(&project, &media, 91)
            .unwrap();
        let a_index = graph.tracks.iter().position(|track| track.id == a).unwrap();
        let bus_index = graph
            .tracks
            .iter()
            .position(|track| track.id == bus)
            .unwrap();
        let master_index = graph.master.unwrap();
        assert_eq!(
            graph.tracks[a_index].chain_latency.load(Ordering::Acquire),
            128
        );
        assert_eq!(
            graph.tracks[bus_index]
                .chain_latency
                .load(Ordering::Acquire),
            64
        );
        assert_eq!(
            graph.tracks[bus_index].input_lag.load(Ordering::Acquire),
            128,
            "bus input arrives after the 128-frame source processor"
        );
        assert_eq!(
            graph.latency_plan.output_lags[bus_index].load(Ordering::Acquire),
            192,
            "bus output adds its own 64-frame processor"
        );
        assert_eq!(
            graph.tracks[master_index].input_lag.load(Ordering::Acquire),
            192
        );
        assert_eq!(
            graph.tracks[master_index]
                .chain_latency
                .load(Ordering::Acquire),
            256
        );
        assert_eq!(
            graph.latency_plan.output_lags[master_index].load(Ordering::Acquire),
            448
        );
        let processor = &graph.tracks[a_index].processors[0];
        let revision = graph.parameter_revision();
        assert!(!graph.can_set_effect_enabled(&[(processor.instance_id, false)]));
        assert!(!graph.set_effect_enabled(&[(processor.instance_id, false)]));
        assert!(
            graph
                .queued_parameter_target(processor.instance_id, "lookahead_ms")
                .is_none()
        );
        assert!(!graph.update_effect_parameters(&[(
            processor.instance_id,
            "lookahead_ms".into(),
            4.0,
        )]));
        assert!(!processor.is_bypassed());
        assert_eq!(graph.parameter_revision(), revision);
        graph.apply_event(BlockEvent {
            sample_offset: 0,
            event: RtEvent::SetPluginParam {
                instance: processor.instance_id,
                parameter: crate::event::RtPluginParameter::BuiltinParamId(1),
                value: 4.0,
                write: AutomationWrite::Commit,
            },
        });
        assert_eq!(graph.static_rebuild_required_event_count(), 1);
        assert_eq!(graph.parameter_revision(), revision);
        let mut actual = vec![0.0; 2048];
        graph.render_offline_block_checked(0, &mut actual).unwrap();
        let mut expected = vec![0.0; actual.len()];
        expected[448 * 2] = 0.75;
        expected[448 * 2 + 1] = -0.375;
        assert_eq!(actual, expected);
    }

    #[test]
    fn strict_profile_rejects_active_fader_and_pan_automation_without_legacy_fallback() {
        let (project, media, a, _, _) = production_fixture(false);
        for target in [
            AutomationTarget::TrackFader { track: a },
            AutomationTarget::TrackPan { track: a },
        ] {
            let lane = float_core::AutomationLane::new(
                float_core::AutomationLaneId::from_uuid(uuid::Uuid::from_u128(0xb00b)),
                target,
                float_core::AutomationTimebase::Musical,
            );
            let mut tracks = project.tracks().to_vec();
            let track = &tracks[0];
            tracks[0] = Track::from_parts(
                track.id(),
                track.kind(),
                track.name(),
                track.clips().to_vec(),
                track.chain().to_vec(),
                vec![lane],
                TrackMixState {
                    volume: track.volume(),
                    pan: track.pan(),
                    mute: track.mute(),
                    solo: track.solo(),
                },
            );
            let candidate = Project::new(
                project.meta().clone(),
                tracks,
                project.mixer().clone(),
                project.pool().to_vec(),
            )
            .unwrap();
            assert!(GraphCompiler::new().compile(&candidate, &media, 99).is_ok());
            assert!(
                matches!(
                    GraphCompiler::new()
                        .with_strict_supported_profile()
                        .compile(&candidate, &media, 100),
                    Err(GraphCompileError::UnsupportedProfile {
                        feature: "active automation",
                        ..
                    })
                ),
                "unqualified active track automation must not enter the static profile"
            );
        }
    }

    #[test]
    fn strict_profile_rejects_unknown_builtin_without_fabricating_capabilities() {
        let (project, media, _, _, _) = production_fixture(false);
        let missing = EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xb00a)),
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.unknown-test-effect".into(),
            },
            "unknown builtin",
            1,
        );
        let mut tracks = project.tracks().to_vec();
        let track = &tracks[0];
        tracks[0] = Track::from_parts(
            track.id(),
            track.kind(),
            track.name(),
            track.clips().to_vec(),
            vec![missing],
            track.automation().to_vec(),
            TrackMixState {
                volume: track.volume(),
                pan: track.pan(),
                mute: track.mute(),
                solo: track.solo(),
            },
        );
        let project = Project::new(
            project.meta().clone(),
            tracks,
            project.mixer().clone(),
            project.pool().to_vec(),
        )
        .unwrap();

        assert!(GraphCompiler::new().compile(&project, &media, 94).is_ok());
        assert!(matches!(
            GraphCompiler::new()
                .with_strict_supported_profile()
                .compile(&project, &media, 95),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "compiled processor instance",
                ..
            })
        ));
    }

    #[test]
    fn semantic_production_snapshot_is_sealed_for_publication() {
        let (project, media, _, _, _) = production_fixture(false);
        let mut graph = GraphCompiler::new()
            .with_strict_supported_profile()
            .compile(&project, &media, 96)
            .unwrap();
        graph.corrupt_semantic_latency_snapshot_for_test();
        assert_eq!(
            graph.validate_publication_contract(),
            Err(GraphCompileError::PreparedContractMismatch)
        );
    }

    #[test]
    fn mixed_audio_bus_semantic_schedule_rejects_a_different_structural_order() {
        let (project, media, _, _, bus_id) = production_fixture(false);
        let mut tracks = project.tracks().to_vec();
        tracks.rotate_right(1);
        let project = Project::new(
            project.meta().clone(),
            tracks,
            project.mixer().clone(),
            project.pool().to_vec(),
        )
        .unwrap();
        let graph = GraphCompiler::new()
            .with_strict_supported_profile()
            .compile(&project, &media, 97)
            .unwrap();
        let bus_index = graph
            .tracks
            .iter()
            .position(|track| track.id == bus_id)
            .unwrap();
        let audio_index = graph
            .tracks
            .iter()
            .position(|track| track.id == TrackId::from_uuid(uuid::Uuid::from_u128(0xb002)))
            .unwrap();
        assert!(
            graph
                .graph_ir
                .serial_order
                .iter()
                .position(|&index| index == audio_index)
                < graph
                    .graph_ir
                    .serial_order
                    .iter()
                    .position(|&index| index == bus_index)
        );
        let dry_index = graph
            .tracks
            .iter()
            .position(|track| track.id == TrackId::from_uuid(uuid::Uuid::from_u128(0xb003)))
            .unwrap();
        let conflicting = vec![bus_index, audio_index, dry_index];
        assert!(matches!(
            GraphIR::compile(
                graph.generation,
                &graph.tracks,
                &graph.sends,
                &graph.port_routes,
                &graph.buffer_plan,
                &conflicting,
            ),
            Err(GraphCompileError::PreparedContractMismatch)
        ));
    }

    #[test]
    fn strict_profile_rejects_bypass_while_legacy_keeps_its_existing_behavior() {
        let (project, media, _, _, _) = production_fixture(true);
        assert!(matches!(
            GraphCompiler::new()
                .with_strict_supported_profile()
                .compile(&project, &media, 92),
            Err(GraphCompileError::UnsupportedProfile {
                feature: "bypassed processor",
                ..
            })
        ));
        assert!(GraphCompiler::new().compile(&project, &media, 93).is_ok());
    }
}

#[cfg(test)]
mod audio_v2_r3_transport_map_integration {
    use super::*;
    use float_core::{
        AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
        ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode,
        PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, SendRoute, StretchMode,
        TimeSignature, Track, TrackMixState,
    };

    #[test]
    fn downstream_automation_step_follows_upstream_processor_content_latency() {
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa241));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa242));
        let limiter_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xa243));
        let compressor_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xa244));
        let mut limiter = EffectInstance::new(
            limiter_id,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.limiter".into(),
            },
            "lookahead",
            0,
        );
        limiter.set_param("lookahead_ms".into(), 2.0);
        limiter.set_param("ceiling_db".into(), 0.0);
        let mut compressor = EffectInstance::new(
            compressor_id,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".into(),
            },
            "compressor",
            1,
        );
        compressor.set_param("threshold_db".into(), 0.0);
        compressor.set_param("ratio".into(), 1.0);
        compressor.set_param("makeup_gain_db".into(), 0.0);
        let lane: AutomationLane = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::from_u128(0xa245),
            "target": {
                "kind": "plugin",
                "instance_id": compressor_id,
                "stable_slot_id": "compressor",
                "plugin_id": {"backend": "built_in", "id": "float.comp"},
                "param_id": "makeup_gain_db"
            },
            "timebase": "absolute_sample",
            "state": {"state": "active"},
            "points": [
                {"at": {"type": "absolute", "start": 0}, "value": 0.1, "curve": {"curve": "hold"}},
                {"at": {"type": "absolute", "start": 200}, "value": 6.0, "curve": {"curve": "hold"}}
            ]
        }))
        .unwrap();
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0xa246)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(512).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, 512, StretchMode::None).unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Automation latency",
            vec![clip],
            vec![limiter, compressor],
            vec![lane],
            TrackMixState::default(),
        );
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa247)),
            sample_rate,
            TempoMap::constant(sample_rate, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            vec![track],
            float_core::MixerState::default(),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/automation-latency.wav",
                "automation-latency",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(Arc::<[f32]>::from(vec![0.1_f32; 512]), 1, sample_rate).unwrap(),
        )]);
        let graph = GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();
        assert_eq!(project.tracks()[0].automation().len(), 1);
        assert_eq!(
            project.tracks()[0].automation()[0].state(),
            &float_core::AutomationLaneState::Active
        );
        assert!(
            graph.tracks[0]
                .processors
                .iter()
                .any(|processor| processor.instance_id == compressor_id)
        );
        assert_eq!(graph.tracks[0].automation.len(), 1);
        let mut output = vec![0.0; 1024];
        graph.render_offline_block_checked(0, &mut output).unwrap();
        let frames = output
            .as_chunks::<2>()
            .0
            .iter()
            .map(|frame| frame[0])
            .collect::<Vec<_>>();
        assert!(frames[199].abs() < 0.12);
        assert!(frames[295].abs() < 0.12);
        assert!(
            frames[296] > 0.18,
            "6 dB automation must follow the 96-frame content latency; samples: {} {} {}",
            frames[199],
            frames[295],
            frames[296]
        );

        // Revisit the same 64-sample loop span while the node input is 128
        // rendered frames behind. The third pass must recover timeline zero
        // through the graph's transport history.
        let graph = GraphCompiler::default()
            .compile(&project, &media, 2)
            .unwrap();
        graph.tracks[0].input_lag.store(128, Ordering::Release);
        let mut first_pass = vec![0.0; 128];
        let mut second_pass = vec![0.0; 128];
        let mut third_pass = vec![0.0; 128];
        let mut fourth_pass = vec![0.0; 128];
        graph
            .render_offline_block_checked(0, &mut first_pass)
            .unwrap();
        graph
            .render_offline_block_checked(0, &mut second_pass)
            .unwrap();
        graph
            .render_offline_block_checked(0, &mut third_pass)
            .unwrap();
        graph
            .render_offline_block_checked(0, &mut fourth_pass)
            .unwrap();
        assert!(first_pass.iter().all(|sample| sample.abs() < 1e-6));
        assert!(second_pass.iter().all(|sample| sample.abs() < 1e-6));
        assert!(
            fourth_pass[64] > 0.08,
            "the fourth short-loop pass must emit the timeline-zero sample after processor latency, got {}",
            fourth_pass[64]
        );
    }

    #[test]
    fn planner_derived_bus_automation_follows_multiple_short_loops() {
        run_planner_loop_automation("bus");
    }

    #[test]
    fn planner_derived_source_prefix_automation_follows_multiple_short_loops() {
        run_planner_loop_automation("source");
    }

    #[test]
    fn planner_derived_bus_fader_follows_multiple_short_loops() {
        run_planner_loop_automation("fader");
    }

    #[test]
    fn planner_derived_master_automation_follows_multiple_short_loops() {
        run_planner_loop_automation("master");
    }

    #[test]
    fn planner_derived_foreign_bus_automation_matches_looped_stereo_content() {
        run_planner_loop_automation("foreign_bus");
    }

    #[test]
    fn planner_derived_foreign_source_automation_matches_looped_stereo_content() {
        run_planner_loop_automation("foreign_source");
    }

    #[test]
    fn planner_derived_foreign_master_automation_matches_looped_stereo_content() {
        run_planner_loop_automation("foreign_master");
    }

    #[test]
    fn planner_rejects_latency_beyond_transport_history() {
        run_planner_loop_automation("history");
    }

    fn run_planner_loop_automation(location: &str) {
        let foreign = matches!(
            location,
            "foreign_source" | "foreign_bus" | "foreign_master"
        );
        let sample_rate = 48_000;
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xa251));
        let source_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa252));
        let bus_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa253));
        let master_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xa259));
        let limiter_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xa254));
        let compressor_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xa255));
        let unity_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xa25a));
        let mut limiter = EffectInstance::new(
            limiter_id,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.limiter".into(),
            },
            "lookahead",
            0,
        );
        limiter.set_param("lookahead_ms".into(), 2.0);
        limiter.set_param("ceiling_db".into(), 0.0);
        let mut compressor = EffectInstance::new(
            compressor_id,
            PluginId {
                backend: if foreign {
                    PluginBackendKind::Vst3
                } else {
                    PluginBackendKind::BuiltIn
                },
                id: if foreign {
                    CONTEXT_GAIN_TEST_PLUGIN_ID.into()
                } else {
                    "float.comp".into()
                },
            },
            "compressor",
            0,
        );
        if foreign {
            compressor.set_param("gain".into(), 0.25);
        } else {
            compressor.set_param("threshold_db".into(), 0.0);
            compressor.set_param("ratio".into(), 1.0);
            compressor.set_param("makeup_gain_db".into(), 0.0);
        }
        let mut unity = EffectInstance::new(
            unity_id,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".into(),
            },
            "unity-after-foreign",
            0,
        );
        unity.set_param("threshold_db".into(), 0.0);
        unity.set_param("ratio".into(), 1.0);
        unity.set_param("makeup_gain_db".into(), 0.0);
        let lane: AutomationLane = serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::from_u128(0xa256),
            "target": if location == "fader" {
                serde_json::json!({"kind":"track_fader", "track":bus_id})
            } else {
                serde_json::json!({"kind":"plugin", "instance_id":compressor_id,
                    "stable_slot_id":"compressor",
                    "plugin_id": if foreign { serde_json::json!({"backend":"vst3","id":CONTEXT_GAIN_TEST_PLUGIN_ID}) } else { serde_json::json!({"backend":"built_in","id":"float.comp"}) },
                    "param_id": if foreign { "gain" } else { "makeup_gain_db" }})
            },
            "timebase":"absolute_sample", "state":{"state":"active"},
            "points":[
                {"at":{"type":"absolute","start":0},"value": if foreign { 0.25 } else { 0.1 },"curve":{"curve":"hold"}},
                {"at":{"type":"absolute","start":32},"value": if foreign { 0.75 } else { 6.0 },"curve":{"curve":"hold"}}
            ]
        }))
        .unwrap();
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(0xa257)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(512).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, 512, StretchMode::None).unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let source = Track::from_parts(
            source_id,
            TrackKind::Audio,
            "Source",
            vec![clip],
            if location == "source" || location == "foreign_source" {
                if foreign {
                    vec![limiter, compressor.clone(), unity.clone()]
                } else {
                    vec![limiter, compressor.clone()]
                }
            } else {
                vec![limiter]
            },
            if location == "source" || location == "foreign_source" {
                vec![lane.clone()]
            } else {
                Vec::new()
            },
            TrackMixState::default(),
        );
        let bus = Track::from_parts(
            bus_id,
            TrackKind::Bus,
            "Bus",
            Vec::new(),
            if location == "bus" || location == "foreign_bus" {
                if foreign {
                    vec![compressor.clone(), unity.clone()]
                } else {
                    vec![compressor.clone()]
                }
            } else {
                Vec::new()
            },
            if location == "bus" || location == "foreign_bus" || location == "fader" {
                vec![lane.clone()]
            } else {
                Vec::new()
            },
            TrackMixState::default(),
        );
        let mut tracks = vec![source, bus];
        if location == "master" || location == "foreign_master" || foreign {
            tracks.push(Track::from_parts(
                master_id,
                TrackKind::Master,
                "Master",
                vec![],
                if location == "master" || location == "foreign_master" {
                    if foreign {
                        vec![compressor.clone(), unity.clone()]
                    } else {
                        vec![compressor.clone()]
                    }
                } else {
                    Vec::new()
                },
                if location == "master" || location == "foreign_master" {
                    vec![lane.clone()]
                } else {
                    Vec::new()
                },
                TrackMixState::default(),
            ));
        }
        let tempo_map = if foreign {
            TempoMap::new(
                sample_rate,
                vec![
                    float_core::TempoSegment::new(BeatTick::ZERO, SampleTime::ZERO, 120.0).unwrap(),
                    float_core::TempoSegment::new(
                        BeatTick::new(960).unwrap(),
                        SampleTime::new(24).unwrap(),
                        60.0,
                    )
                    .unwrap(),
                ],
            )
            .unwrap()
        } else {
            TempoMap::constant(sample_rate, 120.0).unwrap()
        };
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0xa258)),
            sample_rate,
            tempo_map,
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project_state = (
            meta,
            tracks,
            float_core::MixerState::with_sends(
                if foreign { Some(master_id) } else { None },
                vec![SendRoute {
                    source: source_id,
                    destination: bus_id,
                    gain: Db::UNITY,
                    enabled: true,
                    pre_fader: false,
                    source_output: None,
                    destination_input: None,
                }],
            ),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/loop-automation.wav",
                "loop-automation",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        );
        let project = if foreign {
            Project::with_project_state(
                project_state.0,
                project_state.1,
                project_state.2,
                project_state.3,
                Vec::new(),
                Vec::new(),
                float_core::LoopRegion::new(true, 0, 64).unwrap(),
            )
        } else {
            Project::new(
                project_state.0,
                project_state.1,
                project_state.2,
                project_state.3,
            )
        }
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(
                Arc::<[f32]>::from(if foreign {
                    (0..512)
                        .flat_map(|frame| {
                            [0.02 + frame as f32 * 0.0001, -0.04 - frame as f32 * 0.0001]
                        })
                        .collect()
                } else {
                    vec![0.1_f32; 512]
                }),
                if foreign { 2 } else { 1 },
                sample_rate,
            )
            .unwrap(),
        )]);
        let mut graph = GraphCompiler::default()
            .compile(&project, &media, 1)
            .unwrap();
        if foreign {
            let stage_payload_bytes = graph
                .tracks
                .iter()
                .filter_map(|track| track.staged.as_ref())
                .map(|staged| {
                    let atomic = std::mem::size_of::<AtomicU32>();
                    staged.plane_left.len() * atomic
                        + staged.plane_right.len() * atomic
                        + staged
                            .segments
                            .iter()
                            .map(|segment| match segment {
                                StageSegment::Foreign(stage) => {
                                    let buses = [&stage.inputs, &stage.outputs, &stage.aligned];
                                    buses
                                        .iter()
                                        .flat_map(|set| set.iter())
                                        .map(|bus| (bus.left().len() + bus.right().len()) * atomic)
                                        .sum::<usize>()
                                        + stage.previous_left.len() * atomic
                                        + stage.previous_right.len() * atomic
                                        + stage
                                            .fifos
                                            .iter()
                                            .flat_map(|pair| pair.iter())
                                            .map(crate::bus_stage::LatencyFifo::allocated_bytes)
                                            .sum::<usize>()
                                }
                                StageSegment::BuiltIn { .. } => 0,
                            })
                            .sum::<usize>()
                })
                .sum::<usize>();
            let track_scratch_bytes = [
                &graph.track_output_scratch,
                &graph.track_pre_fader_scratch,
                &graph.track_send_output_scratch,
            ]
            .iter()
            .flat_map(|planes| planes.iter())
            .map(|plane| plane.len() * std::mem::size_of::<AtomicStereoSample>())
            .sum::<usize>();
            let persistent_bytes = graph
                .tracks
                .iter()
                .map(|track| {
                    track.main_output_delay.allocated_bytes()
                        + track
                            .route_tap
                            .as_ref()
                            .map_or(0, RouteTap::allocated_bytes)
                })
                .sum::<usize>()
                + graph
                    .sends
                    .iter()
                    .map(|send| send.delay.allocated_bytes())
                    .sum::<usize>()
                + graph
                    .port_routes
                    .iter()
                    .map(|route| route.delay.allocated_bytes())
                    .sum::<usize>();
            let workspace_bytes = (graph.latency_plan.output_lags.len()
                + graph.latency_plan.candidates.input_lags.len()
                + graph.latency_plan.candidates.output_lags.len()
                + graph.latency_plan.candidates.chain_latencies.len())
                * std::mem::size_of::<AtomicU32>()
                + std::mem::size_of::<AtomicU64>()
                + crate::transport_map::allocated_bytes();
            let observed_payload_bytes =
                track_scratch_bytes + stage_payload_bytes + persistent_bytes + workspace_bytes;
            assert_eq!(
                graph.buffer_plan.stage_payload_bytes, stage_payload_bytes,
                "stage payload count must come from observed allocation lengths"
            );
            assert_eq!(
                graph.buffer_plan.bytes, observed_payload_bytes,
                "BufferPlan.bytes must equal independently observed owned payload; plan={}, observed={observed_payload_bytes}, stage={stage_payload_bytes}",
                graph.buffer_plan.bytes
            );
            assert!(
                graph.warnings().is_empty(),
                "actual context-gain helper must compile without degradation warnings: {:?}",
                graph.warnings()
            );
            let chain = graph
                .tracks
                .iter()
                .flat_map(|track| &track.processors)
                .find(|processor| processor.instance_id == compressor_id)
                .and_then(|processor| match &processor.processor {
                    CompiledProcessorKind::SandboxGain(chain) => Some(chain),
                    _ => None,
                })
                .expect("the qualified probe must be the compiled foreign processor");
            let qualification = chain.subspan_qualification();
            assert!(qualification.strict_context && qualification.variable_frames);
            assert_eq!(qualification.prepared_frames, 128);
        }
        let bus_index = graph
            .tracks
            .iter()
            .position(|track| track.id == bus_id)
            .unwrap();
        assert_eq!(
            graph.tracks[bus_index].input_lag.load(Ordering::Acquire),
            if location == "foreign_source" {
                224
            } else {
                96
            }
        );
        if location == "foreign_bus" {
            assert_eq!(
                graph.tracks[bus_index].automation[0].rendered_value(32),
                Some(0.75)
            );
        }
        if foreign {
            assert_eq!(graph.render_audit().endpoint_lag_frames, Some(224));
            let (source_input, source_output) = graph.track_latency_plan(source_id).unwrap();
            assert_eq!(source_input, 0);
            assert_eq!(
                source_output,
                if location == "foreign_source" {
                    224
                } else {
                    96
                }
            );
            let (bus_input, _) = graph.track_latency_plan(bus_id).unwrap();
            assert_eq!(
                bus_input,
                if location == "foreign_source" {
                    224
                } else {
                    96
                }
            );
        }

        if location == "history" {
            let before = graph.track_latency_plan(bus_id);
            assert!(
                graph.inject_reported_latency_for_test(limiter_id, 131_072),
                "latency beyond retained history must reject PDC candidate before publication"
            );
            assert_eq!(graph.track_latency_plan(bus_id), before);
            assert!(graph.last_pdc_failure().is_some());
            return;
        }

        let mut render_frame = 0;
        let quantum = if foreign { 64 } else { 32 };
        for pass in 0..12 {
            let mut output = vec![0.0_f32; quantum * 2];
            graph
                .render_offline_block_checked_with_target(
                    (render_frame % 64) as u64,
                    &mut output,
                    if foreign { None } else { Some(bus_index) },
                )
                .unwrap();
            for (frame, samples) in output.as_chunks::<2>().0.iter().enumerate() {
                let position = render_frame + frame;
                let expected = if foreign {
                    let content = position as i64 - 224;
                    if content < 0 {
                        [0.0, 0.0]
                    } else {
                        let loop_position = content.rem_euclid(64) as usize;
                        let automation = if loop_position < 32 { 0.25 } else { 0.75 };
                        let transport_gain = (if loop_position < 24 { 1.0 } else { 0.5 })
                            * (1.0 + (content / 64) as f32 * 0.1)
                            * 0.75;
                        let source_frame = content.rem_euclid(64) as usize;
                        let gain = if location == "foreign_bus" {
                            1.0 + automation * transport_gain
                        } else {
                            2.0 * automation * transport_gain
                        };
                        [
                            (0.02 + source_frame as f32 * 0.0001) * gain,
                            (-0.04 - source_frame as f32 * 0.0001) * gain,
                        ]
                    }
                } else if position < 96 {
                    [0.0, 0.0]
                } else {
                    let db = if ((position - 96) % 64) < 32 {
                        0.1_f32
                    } else {
                        6.0_f32
                    };
                    let sample = 0.1 * 10.0_f32.powf(db / 20.0);
                    [sample, sample]
                };
                for (channel, actual) in samples.iter().enumerate() {
                    assert!(
                        (actual - expected[channel]).abs() <= 1.0e-6,
                        "pass {pass}, render frame {position}, channel {channel}: expected {}, got {actual}",
                        expected[channel]
                    );
                }
            }
            render_frame += quantum;
        }
        if foreign {
            for callback_frames in [1_usize, 31, 64, 127, 128, 257, 1_024, 4_096] {
                let mut output = vec![0.0_f32; callback_frames * 2];
                let mut offset = 0;
                while offset < callback_frames {
                    let timeline = (render_frame + offset) % 64;
                    let chunk = (callback_frames - offset).min(64 - timeline);
                    graph
                        .render_offline_block_checked_with_target(
                            timeline as u64,
                            &mut output[offset * 2..(offset + chunk) * 2],
                            None,
                        )
                        .unwrap();
                    offset += chunk;
                }
                for (frame, samples) in output.as_chunks::<2>().0.iter().enumerate() {
                    let position = render_frame + frame;
                    let content = position as i64 - 224;
                    let expected = if content < 0 {
                        [0.0, 0.0]
                    } else {
                        let timeline = content.rem_euclid(64) as usize;
                        let automation = if timeline < 32 { 0.25 } else { 0.75 };
                        let tempo = if timeline < 24 { 1.0 } else { 0.5 };
                        let context = tempo * (1.0 + (content / 64) as f32 * 0.1) * 0.75;
                        let source = [
                            0.02 + timeline as f32 * 0.0001,
                            -0.04 - timeline as f32 * 0.0001,
                        ];
                        if location == "foreign_bus" {
                            [
                                source[0] * (1.0 + automation * context),
                                source[1] * (1.0 + automation * context),
                            ]
                        } else {
                            [
                                source[0] * automation * context * 2.0,
                                source[1] * automation * context * 2.0,
                            ]
                        }
                    };
                    for channel in 0..2 {
                        assert!(
                            (samples[channel] - expected[channel]).abs() <= 1.0e-6,
                            "callback {callback_frames}, render frame {position}, channel {channel}: expected {}, got {}",
                            expected[channel],
                            samples[channel]
                        );
                    }
                }
                render_frame += callback_frames;
            }
            let submissions = graph
                .sandbox_submission_sequence_for_test(compressor_id)
                .expect("test plug-in is attached to the actual sandbox child");
            assert!(
                submissions >= 100,
                "expected at least 100 actual helper submissions after the 64-frame loop and callback partition matrix, got {submissions}"
            );
            let before_rt = submissions;
            let (_, mut events) = crate::event::event_queue(1_024);
            let mut rt_output = [0.0_f32; 64 * 2];
            graph.render_block(
                0,
                &mut rt_output,
                &mut events,
                TransportRenderContext {
                    playing: true,
                    recording: false,
                    loop_enabled: true,
                    loop_start: 0,
                    loop_end: 64,
                    timeline_epoch: 1,
                    transport_epoch: 0,
                },
            );
            assert_eq!(
                graph.sandbox_submission_sequence_for_test(compressor_id),
                Some(before_rt + 1),
                "RT rendering must publish one qualified helper block per invocation"
            );
            let generation = graph.generation();
            graph.corrupt_scratch_plan_for_test();
            assert!(matches!(
                graph.validate_publication_contract(),
                Err(GraphCompileError::PreparedContractMismatch)
            ));
            assert_eq!(
                graph.generation(),
                generation,
                "candidate rejection preserves the current graph generation"
            );
        }
    }
}

#[cfg(test)]
mod buffer_plan_tests {
    use super::*;

    #[test]
    fn budget_preflight_rejects_large_graphs_and_checked_sum_overflow() {
        assert!(matches!(
            BufferPlan::preflight_minimum(4_000, MAX_HOSTED_BLOCK_FRAMES),
            Err(GraphCompileError::BufferBudgetExceeded { .. })
        ));
        assert_eq!(checked_payload_sum([usize::MAX, 1]), usize::MAX);
        assert!(matches!(
            BufferPlan::preflight_minimum(usize::MAX, usize::MAX),
            Err(GraphCompileError::BufferBudgetExceeded {
                required_bytes: usize::MAX,
                ..
            })
        ));
    }

    #[test]
    fn stage_layout_counts_bus_channels_and_fifo_samples_exactly() {
        let bytes = staged_payload_bytes_for_layout(4, [(8, 3, 2, 1)]);
        assert_eq!(bytes, 112 * std::mem::size_of::<AtomicU32>());
        assert_eq!(
            staged_payload_bytes_for_layout(4, [(usize::MAX, usize::MAX, 0, 0)]),
            usize::MAX
        );
    }

    #[test]
    fn slot_plan_tracks_serial_writer_and_rejects_duplicate_physical_writer() {
        let ids = [
            TrackId::from_uuid(uuid::Uuid::from_u128(1)),
            TrackId::from_uuid(uuid::Uuid::from_u128(2)),
        ];
        let mut slots = Vec::new();
        for (track_index, track) in ids.iter().enumerate() {
            let writer = usize::from(track_index == 0);
            for role in [
                ScratchRole::PostFader,
                ScratchRole::PreFader,
                ScratchRole::SendOutput,
            ]
            .into_iter()
            {
                let index = slots.len();
                slots.push(ScratchSlot {
                    track: *track,
                    role,
                    frames: 128,
                    channels: 2,
                    writer_ordinal: writer,
                    birth_ordinal: writer,
                    last_read_ordinal: writer,
                    physical_index: index,
                });
            }
        }
        let kinds = [TrackKind::Audio, TrackKind::Bus];
        assert!(validate_scratch_slot_records(&slots, &ids, &kinds, 128, &[1, 0]).is_ok());
        slots[0].last_read_ordinal = 0;
        assert!(validate_scratch_slot_records(&slots, &ids, &kinds, 128, &[1, 0]).is_err());
        slots[0].last_read_ordinal = 1;
        slots[4].physical_index = slots[0].physical_index;
        assert!(validate_scratch_slot_records(&slots, &ids, &kinds, 128, &[1, 0]).is_err());
        slots[4].physical_index = slots.len();
        assert!(validate_scratch_slot_records(&slots, &ids, &kinds, 128, &[1, 0]).is_err());
    }
}

#[cfg(test)]
mod pdc_continuity_tests;

#[cfg(test)]
mod variable_sandbox_block_tests {
    //! Variable host-block contract for the one-block sandbox pipeline.
    //!
    //! The sandbox returns the *previous* callback's audio on each RT call, so
    //! [`float_plugin_sandbox::SandboxGainChain::process_bus_buffers_rt_block`]
    //! reports `output_frames` from `last_block_frames` *before* the current
    //! call (0 on the warmup call). The graph pushes exactly that many frames
    //! into each [`crate::bus_stage::LatencyFifo`] and pops the current
    //! call's frames, which telescopes FIFO depth to `delay - current` instead
    //! of growing it. These tests lock that ruling in and reject the
    //! `min(previous, current)` / `output_frames = current` proposal: at a
    //! 960 -> 480 step (scaled to 128 -> 64 here, same 2:1 ratio) it would
    //! discard half of the previous block's samples.
    use float_plugin_sandbox::{SandboxBusBuffer, SandboxGainChain};
    use std::sync::atomic::Ordering;

    fn bus_left(bus: &SandboxBusBuffer, frame: usize) -> f32 {
        f32::from_bits(bus.left()[frame].load(Ordering::Relaxed))
    }

    fn bus_right(bus: &SandboxBusBuffer, frame: usize) -> f32 {
        f32::from_bits(bus.right()[frame].load(Ordering::Relaxed))
    }

    fn fill_stereo(bus: &SandboxBusBuffer, frames: usize, base: f32) {
        for frame in 0..frames {
            bus.left()[frame].store((base + frame as f32).to_bits(), Ordering::Relaxed);
            bus.right()[frame].store((-(base + frame as f32)).to_bits(), Ordering::Relaxed);
        }
    }

    #[test]
    fn rt_bus_block_reports_previous_frames_and_preserves_samples() {
        let chain = SandboxGainChain::local_fallback(0);
        let capacity = chain.block_frames();
        assert_eq!(capacity, 128);
        let inputs = [SandboxBusBuffer::new(0, 2, capacity)];
        let outputs = [SandboxBusBuffer::new(0, 2, capacity)];

        // Warmup: nothing to return yet; the initial `last_block_frames` is 0.
        fill_stereo(&inputs[0], 128, 1000.0);
        let warmup = chain.process_bus_buffers_rt_block(128, &inputs, &outputs);
        assert!(
            !warmup.ready,
            "first block after publish is silence, not audio"
        );
        assert_eq!(warmup.output_frames, 0, "warmup reports the initial 0");

        // Shrink 128 -> 64: the full 128-sample previous block must survive.
        // `min(previous, current)` would report 64 and drop 64 samples here.
        fill_stereo(&inputs[0], 64, 2000.0);
        let shrunk = chain.process_bus_buffers_rt_block(64, &inputs, &outputs);
        assert!(shrunk.ready);
        assert_eq!(
            shrunk.output_frames, 128,
            "output_frames is the previous callback's frames, not current"
        );
        for frame in 0..128 {
            assert_eq!(bus_left(&outputs[0], frame), 1000.0 + frame as f32);
            assert_eq!(bus_right(&outputs[0], frame), -(1000.0 + frame as f32));
        }

        // Grow 64 -> 128: only the 64 valid previous frames are reported, and
        // the tail beyond them is out of contract (the graph pushes only
        // `0..output_frames`, see `run_stages`).
        fill_stereo(&inputs[0], 128, 3000.0);
        let grown = chain.process_bus_buffers_rt_block(128, &inputs, &outputs);
        assert!(grown.ready);
        assert_eq!(grown.output_frames, 64);
        for frame in 0..64 {
            assert_eq!(bus_left(&outputs[0], frame), 2000.0 + frame as f32);
            assert_eq!(bus_right(&outputs[0], frame), -(2000.0 + frame as f32));
        }

        assert_eq!(
            chain.underrun_count(),
            0,
            "local fallback always completes; silence here is warmup, not underrun"
        );
    }

    #[test]
    fn random_variable_chunks_preserve_every_sample_in_order() {
        let chain = SandboxGainChain::local_fallback(0);
        let capacity = chain.block_frames();
        let inputs = [SandboxBusBuffer::new(0, 2, capacity)];
        let outputs = [SandboxBusBuffer::new(0, 2, capacity)];

        // Deterministic LCG chunks in 1..=capacity; no RNG dependency.
        let mut state: u64 = 0x1234_5678_9abc_def1;
        let mut next_chunk = move || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            1 + (state >> 33) as usize % capacity
        };

        let mut published: Vec<f32> = Vec::new();
        let mut collected: Vec<f32> = Vec::new();
        let mut first = true;
        for call in 0..60 {
            let frames = next_chunk();
            let base = 10_000.0 + call as f32 * 1_000.0;
            fill_stereo(&inputs[0], frames, base);
            published.extend((0..frames).map(|frame| base + frame as f32));
            let block = chain.process_bus_buffers_rt_block(frames, &inputs, &outputs);
            if first {
                assert!(!block.ready);
                assert_eq!(block.output_frames, 0);
                first = false;
                continue;
            }
            assert!(block.ready, "local fallback never underruns");
            collected.extend((0..block.output_frames).map(|frame| bus_left(&outputs[0], frame)));
        }
        // The pipeline delays by exactly one block: everything published
        // except the final in-flight block has arrived, in order, with no
        // growth, loss, or duplication.
        let last_chunk = published.len() - collected.len();
        assert!(last_chunk > 0 && last_chunk <= capacity);
        assert_eq!(collected, &published[..published.len() - last_chunk]);
        assert_eq!(chain.underrun_count(), 0);
    }

    #[test]
    fn graph_fifo_telescopes_instead_of_growing_under_variable_chunks() {
        use crate::bus_stage::LatencyFifo;

        // Mirrors the `run_stages` contract exactly: push the previous
        // callback's block, pop the current callback's frames.
        fn drive(delay: usize, chunks: &[usize], input: &[f32]) -> Vec<f32> {
            let fifo = LatencyFifo::new(delay);
            let mut previous: &[f32] = &[];
            let mut offset = 0;
            let mut output = Vec::new();
            for &frames in chunks {
                for &sample in previous {
                    fifo.push(sample);
                }
                previous = &input[offset..offset + frames];
                offset += frames;
                output.extend((0..frames).map(|_| fifo.pop()));
            }
            output
        }

        // Exact 960 -> 480 -> 960 cadence: a fixed 960-frame delay, no loss.
        let input = (1..=2400).map(|value| value as f32).collect::<Vec<_>>();
        let output = drive(960, &[960, 480, 960], &input);
        assert_eq!(output.len(), 2400);
        assert!(output[..960].iter().all(|sample| *sample == 0.0));
        assert_eq!(&output[960..], &input[..1440]);

        // Many random chunks against the bounded capacity (2 * 960): the
        // delay stays exactly one graph block for every chunking.
        let mut state: u64 = 0x0fed_cba9_8765_4321;
        let mut chunks = Vec::new();
        let mut total = 0;
        while chunks.len() < 48 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let frames = 1 + (state >> 33) as usize % 960;
            chunks.push(frames);
            total += frames;
        }
        let input = (1..=total).map(|value| value as f32).collect::<Vec<_>>();
        let output = drive(960, &chunks, &input);
        assert_eq!(output.len(), total);
        assert!(output[..960].iter().all(|sample| *sample == 0.0));
        assert_eq!(&output[960..], &input[..total - 960]);
    }
}

#[cfg(all(test, feature = "test-clap-lifecycle"))]
#[path = "a1_error_contract_tests.rs"]
pub(crate) mod a1_error_contract_tests;

#[cfg(all(test, feature = "test-clap-lifecycle"))]
#[path = "stage_context_refusal_tests.rs"]
mod stage_context_refusal_tests;

#[cfg(all(test, feature = "test-clap-lifecycle"))]
#[path = "stage_context_refusal_dependent_repair_tests.rs"]
mod stage_context_refusal_dependent_repair_tests;

#[cfg(all(test, feature = "test-clap-lifecycle"))]
impl CompiledGraph {
    // Single owner, between callbacks only; hold the existing adapter admission seam.
    pub(crate) fn g4_test_set_hosted_chain_busy(&self, instance: InstanceId, busy: bool) -> bool {
        for track in &self.tracks {
            for processor in &track.processors {
                if processor.instance_id == instance
                    && let CompiledProcessorKind::Hosted { .. } = &processor.processor
                    && let Some(chain) = &track.hosted_chain
                {
                    chain.test_set_chain_busy(busy);
                    return true;
                }
            }
        }
        false
    }
}

/// Exact minimum preflight payload and production budget for capacity fixtures.
#[cfg(test)]
pub(crate) fn buffer_plan_minimum_for_test(track_count: usize, frames: usize) -> (usize, usize) {
    (
        BufferPlan::minimum_payload_bytes(track_count, frames),
        MAX_GRAPH_TRACK_SCRATCH_BYTES,
    )
}

#[cfg(test)]
mod midi_join_compilation_tests {
    use super::*;
    use float_core::{MidiClipContent, MidiEvent, MidiEventKind, Note, TempoMap};

    #[test]
    fn joined_content_preserves_compiled_stream_for_clip_topologies() {
        let tick = |n| BeatTick::new(n).unwrap();
        let tempo = TempoMap::constant(48_000, 120.0).unwrap();
        let id = float_core::ClipId::from_uuid(uuid::Uuid::from_u128(1));
        for (second_start, trimmed) in [
            (4_000_000, false),
            (4_000_000, true),
            (2_500_000, true),
            (8_000_000, true),
        ] {
            let local = if trimmed { 960_000 } else { 0 };
            let first = MidiClipContent {
                local_start: tick(local),
                local_len: tick(1_920_000),
                notes: vec![Note::new(
                    tick(if trimmed { 480_000 } else { 100_000 }),
                    tick(960_000),
                    60,
                    90,
                )],
                events: vec![
                    MidiEvent::new(
                        tick(200_000),
                        MidiEventKind::ControlChange {
                            controller: 1,
                            value: 23,
                        },
                    ),
                    MidiEvent::new(tick(400_000), MidiEventKind::PitchBend { value: 9000 }),
                    MidiEvent::new(tick(1_200_000), MidiEventKind::ProgramChange { program: 8 }),
                ],
            };
            let second = MidiClipContent {
                local_start: tick(0),
                local_len: tick(1_920_000),
                notes: vec![Note::new(tick(100_000), tick(960_000), 64, 80)],
                events: vec![],
            };
            let start = 1_920_000;
            let shift = if trimmed { 760_000 } else { 0 };
            let mut joined = first.clone();
            joined.local_start = tick(shift);
            joined.local_len = tick(second_start + 1_920_000 - start);
            for note in &mut joined.notes {
                note.start = tick(note.start.get() - local + shift);
            }
            for event in &mut joined.events {
                event.at = tick(event.at.get() - local + shift);
            }
            joined.notes.extend(second.notes.iter().map(|n| Note {
                start: tick(n.start.get() + second_start - start + shift),
                ..*n
            }));
            let mut original_events = Vec::new();
            let mut original_notes = Vec::new();
            for (at, clip) in [(start, &first), (second_start, &second)] {
                let placement = ClipPlacement::Musical { start: tick(at) };
                compile_midi_events(id, placement, clip, false, &tempo, &mut original_events)
                    .unwrap();
                compile_midi_notes(id, placement, clip, false, &tempo, &mut original_notes)
                    .unwrap();
            }
            let mut joined_events = Vec::new();
            let mut joined_notes = Vec::new();
            let placement = ClipPlacement::Musical { start: tick(start) };
            compile_midi_events(id, placement, &joined, false, &tempo, &mut joined_events).unwrap();
            compile_midi_notes(id, placement, &joined, false, &tempo, &mut joined_notes).unwrap();
            assert_eq!(
                original_events
                    .iter()
                    .map(|e| (e.sample, e.kind, e.channel))
                    .collect::<Vec<_>>(),
                joined_events
                    .iter()
                    .map(|e| (e.sample, e.kind, e.channel))
                    .collect::<Vec<_>>()
            );
            assert_eq!(
                original_notes
                    .iter()
                    .map(|n| (n.start_sample, n.end_sample, n.key, n.velocity, n.channel))
                    .collect::<Vec<_>>(),
                joined_notes
                    .iter()
                    .map(|n| (n.start_sample, n.end_sample, n.key, n.velocity, n.channel))
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[cfg(test)]
mod group_compile_cost_regression {
    use super::*;
    use float_core::{
        Db, EffectInstance, MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta,
        TimeSignature, Track, TrackMixState, TrackOutputGroup,
    };

    #[test]
    fn many_groups_compile_with_bounded_routing_solo_input_visits() {
        const N: usize = 16;
        let id = |n| TrackId::from_uuid(uuid::Uuid::from_u128(0x10000 + n as u128));
        let insert_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0x22222));
        let mut tracks = Vec::new();
        let mut groups = Vec::new();
        for n in 0..N {
            for m in 0..2 {
                tracks.push(Track::from_parts(
                    id(n * 2 + m),
                    TrackKind::Audio,
                    "source",
                    vec![],
                    if n == 0 && m == 0 {
                        vec![EffectInstance::new(
                            insert_id,
                            PluginId {
                                backend: PluginBackendKind::BuiltIn,
                                id: "float.limiter".into(),
                            },
                            "limiter",
                            0,
                        )]
                    } else {
                        vec![]
                    },
                    vec![],
                    TrackMixState {
                        volume: Db::new(-3.0).unwrap(),
                        ..Default::default()
                    },
                ));
            }
            groups.push(TrackOutputGroup {
                bus: id(2 * N + n),
                members: vec![id(n * 2), id(n * 2 + 1)],
                collapsed: n % 2 == 0,
            });
        }
        for n in 0..N {
            tracks.push(Track::from_parts(
                id(2 * N + n),
                TrackKind::Bus,
                "bus",
                vec![],
                vec![],
                vec![],
                TrackMixState {
                    solo: n == N - 1,
                    ..Default::default()
                },
            ));
        }
        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(0x999)),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(meta, tracks, MixerState::default(), vec![])
            .unwrap()
            .with_track_groups(groups)
            .unwrap();
        GROUP_LOOKUP_VISITS.with(|v| v.set(0));
        let graph = GraphCompiler::default()
            .compile(&project, &PlaybackMedia::new(), 1)
            .unwrap();
        let visits = GROUP_LOOKUP_VISITS.with(|v| v.get());
        assert_eq!(graph.tracks.len(), 3 * N);
        for (n, track) in graph.tracks.iter().enumerate() {
            assert_eq!(track.id, id(n));
            assert_eq!(track.group_bus, (n < 2 * N).then(|| id(2 * N + n / 2)));
            assert_eq!(
                track.audible_by_solo.load(Ordering::Relaxed),
                n >= 2 * N || n / 2 == N - 1
            );
            assert_eq!(
                f64::from_bits(track.gain_db_bits.load(Ordering::Relaxed)),
                if n < 2 * N { -3.0 } else { 0.0 }
            );
            if n == 0 {
                assert_eq!(track.processors.len(), 1);
                assert_eq!(track.processors[0].instance_id, insert_id);
            } else {
                assert!(track.processors.is_empty());
            }
        }
        println!("routing/solo input visits: {visits}");
        assert!(
            visits <= 8 * (3 * N + 2 * N + N),
            "routing/solo input visits: {visits}"
        );
    }
}

#[cfg(test)]
mod native_automation_budget_tests {
    use super::*;
    use float_core::{
        AudioClipContent, AutomationLane, Clip, ClipContent, ClipExtent, ClipFades, ClipId,
        ClipPlacement, Db, EffectInstance, MediaAsset, MediaId, MediaStorageMode, MixerState,
        PluginBackendKind, PluginId, ProjectId, ProjectMeta, SampleTime, StretchMode,
        TimeSignature, Track, TrackMixState,
    };

    const SANDBOX_GAIN: &str = "dev.floatdaw.sandbox-gain-test";

    fn lane(
        id: u128,
        instance: InstanceId,
        backend: &str,
        plugin: &str,
        param: &str,
        slot: &str,
        points: serde_json::Value,
    ) -> AutomationLane {
        serde_json::from_value(serde_json::json!({
            "id": uuid::Uuid::from_u128(id),
            "target": {
                "kind": "plugin",
                "instance_id": instance,
                "stable_slot_id": slot,
                "plugin_id": {"backend": backend, "id": plugin},
                "param_id": param
            },
            "timebase": "absolute_sample",
            "state": {"state": "active"},
            "points": points
        }))
        .unwrap()
    }

    fn sandbox_effect(instance: InstanceId) -> EffectInstance {
        EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: SANDBOX_GAIN.into(),
            },
            "foreign",
            0,
        )
    }

    fn constant_clip(id: u128, media_id: MediaId, len: i64) -> Clip {
        Clip::new(
            ClipId::from_uuid(uuid::Uuid::from_u128(id)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(len).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, len, StretchMode::None).unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap()
    }

    fn meta(id: u128) -> ProjectMeta {
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::from_u128(id)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap()
    }

    fn sandbox_chain(processor: &CompiledProcessor) -> &Arc<SandboxGainChain> {
        match &processor.processor {
            CompiledProcessorKind::SandboxGain(chain) => chain,
            _ => panic!("expected a sandboxed processor"),
        }
    }

    /// Three ramping native lanes on one VST3/AU instance must all reach the
    /// sandbox every quantum, ending on their block-end value, without
    /// overflowing the per-block parameter queue.
    #[test]
    fn native_lanes_on_one_instance_stay_within_the_block_event_budget() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf101));
        let ramp = serde_json::json!([
            {"at": {"type": "absolute", "start": 0}, "value": 0.0, "curve": {"curve": "linear"}},
            {"at": {"type": "absolute", "start": 4096}, "value": 1.0, "curve": {"curve": "linear"}}
        ]);
        let lanes = ["gain", "1", "2"]
            .iter()
            .enumerate()
            .map(|(n, param)| {
                lane(
                    0xf110 + n as u128,
                    instance,
                    "vst3",
                    SANDBOX_GAIN,
                    param,
                    "foreign",
                    ramp.clone(),
                )
            })
            .collect::<Vec<_>>();
        let track = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0xf102)),
            TrackKind::Audio,
            "Native lanes",
            Vec::new(),
            vec![sandbox_effect(instance)],
            lanes,
            TrackMixState::default(),
        );
        let project =
            Project::new(meta(0xf103), vec![track], MixerState::default(), Vec::new()).unwrap();
        let graph = GraphCompiler::new()
            .with_disabled_backends(DisabledPluginBackends::NONE)
            .compile(&project, &PlaybackMedia::new(), 0)
            .unwrap();
        assert_eq!(graph.tracks[0].automation.len(), 3);
        let chain = Arc::clone(sandbox_chain(&graph.tracks[0].processors[0]));
        let lost_before = chain.input_event_diagnostics().lost_blocks;
        for block in 0..4_u64 {
            let mut output = vec![0.0; 256];
            graph
                .render_offline_block_checked(block * 128, &mut output)
                .unwrap();
            let events = chain.published_parameter_events_for_test();
            assert!(
                events.len() <= float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS,
                "{} events",
                events.len()
            );
            for parameter_id in [0, 1, 2] {
                let last = events
                    .iter()
                    .filter(|event| event.parameter_id == parameter_id)
                    .max_by_key(|event| event.sample_offset)
                    .unwrap_or_else(|| {
                        panic!("block {block}: no event for parameter {parameter_id}")
                    });
                assert_eq!(
                    last.sample_offset, 127,
                    "block {block}: parameter {parameter_id} must end on the block-end value"
                );
                let expected = (block * 128 + 127) as f64 / 4096.0;
                assert!(
                    (last.value - expected).abs() < 1e-9,
                    "block {block}: parameter {parameter_id} = {} (expected {expected})",
                    last.value
                );
            }
        }
        assert_eq!(
            chain.input_event_diagnostics().lost_blocks,
            lost_before,
            "generated automation must never overflow the sandbox queue"
        );
    }

    /// Music refuses an instance whose lanes could not all reach it each block
    /// instead of silently dropping their points.
    #[test]
    fn music_refuses_native_lanes_beyond_the_per_instance_budget() {
        let refusal = |lanes: usize| {
            let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf301));
            let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xf302));
            let lanes = (0..lanes)
                .map(|n| {
                    lane(
                        0xf400 + n as u128,
                        instance,
                        "vst3",
                        SANDBOX_GAIN,
                        &format!("vst3:{}", n + 1),
                        "foreign",
                        serde_json::json!([
                            {"at": {"type": "absolute", "start": 0}, "value": 0.5, "curve": {"curve": "hold"}}
                        ]),
                    )
                })
                .collect::<Vec<_>>();
            let track = Track::from_parts(
                TrackId::from_uuid(uuid::Uuid::from_u128(0xf303)),
                TrackKind::Audio,
                "Native lanes",
                Vec::new(),
                vec![sandbox_effect(instance)],
                lanes,
                TrackMixState::default(),
            );
            let project = Project::new(
                meta(0xf304),
                vec![track, Track::new(master, TrackKind::Master, "Master")],
                MixerState::new(Some(master)),
                Vec::new(),
            )
            .unwrap();
            match GraphCompiler::new()
                .with_disabled_backends(DisabledPluginBackends::NONE)
                .with_semantic_music_making_profile()
                .compile(&project, &PlaybackMedia::new(), 0)
            {
                Err(GraphCompileError::UnsupportedProfile { reason, .. }) => {
                    reason.contains("native automation lanes per VST3/AU instance")
                }
                _ => false,
            }
        };
        assert!(!refusal(MAX_MUSIC_NATIVE_LANES_PER_INSTANCE));
        assert!(refusal(MAX_MUSIC_NATIVE_LANES_PER_INSTANCE + 1));
    }

    /// A single lane that fits keeps one sample-accurate point per frame.
    #[test]
    fn native_event_stride_keeps_per_frame_points_when_the_budget_allows() {
        assert_eq!(native_automation_event_stride(1, 128), 1);
        assert_eq!(native_automation_event_stride(0, 128), 1);
        for lanes in 1..=MAX_MUSIC_NATIVE_LANES_PER_INSTANCE {
            for block_frames in [1, 64, 128, 256, 441, 512, 1024] {
                let stride = native_automation_event_stride(lanes, block_frames);
                // Worst case: three content intervals per packet, each adding a
                // partial stride window and an interval-end anchor.
                let per_lane = if stride == 1 {
                    block_frames
                } else {
                    block_frames.div_ceil(stride) + 2 * 3 - 1
                };
                assert!(
                    lanes * per_lane <= NATIVE_AUTOMATION_EVENT_BUDGET,
                    "lanes {lanes}, frames {block_frames}, stride {stride}"
                );
            }
        }
    }

    /// A BuiltIn lane before the first sandbox on a Master that receives
    /// latency-delayed audio follows the retained content time, like the
    /// unstaged chain does.
    #[test]
    fn staged_master_prefix_automation_follows_retained_input_lag() {
        assert_eq!(
            staged_prefix_step_frame(true, 0) + 64,
            staged_prefix_step_frame(true, 64)
        );
    }

    #[test]
    fn staged_bus_prefix_automation_follows_retained_input_lag() {
        assert_eq!(
            staged_prefix_step_frame(false, 0) + 64,
            staged_prefix_step_frame(false, 64)
        );
    }

    /// Returns the first output frame at which a 0.1 dB -> 6 dB makeup step on
    /// the staged prefix becomes audible (a Bus output also carries the
    /// PDC-aligned dry source, so the step is detected as an absolute rise).
    fn staged_prefix_step_frame(master: bool, input_lag: u32) -> usize {
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0xf201));
        let source_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf202));
        let target_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xf203));
        let compressor_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf204));
        let foreign_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0xf205));
        let mut compressor = EffectInstance::new(
            compressor_id,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".into(),
            },
            "compressor",
            0,
        );
        compressor.set_param("threshold_db".into(), 0.0);
        compressor.set_param("ratio".into(), 1.0);
        compressor.set_param("makeup_gain_db".into(), 0.0);
        let step = lane(
            0xf206,
            compressor_id,
            "built_in",
            "float.comp",
            "makeup_gain_db",
            "compressor",
            serde_json::json!([
                {"at": {"type": "absolute", "start": 0}, "value": 0.1, "curve": {"curve": "hold"}},
                {"at": {"type": "absolute", "start": 300}, "value": 6.0, "curve": {"curve": "hold"}}
            ]),
        );
        let frames = 1024_u64;
        let source = Track::from_parts(
            source_id,
            TrackKind::Audio,
            "Source",
            vec![constant_clip(0xf207, media_id, (frames * 2) as i64)],
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        );
        let target = Track::from_parts(
            target_id,
            if master {
                TrackKind::Master
            } else {
                TrackKind::Bus
            },
            "Target",
            Vec::new(),
            vec![compressor, sandbox_effect(foreign_id)],
            vec![step],
            TrackMixState::default(),
        );
        let mixer = if master {
            MixerState::new(Some(target_id))
        } else {
            MixerState::with_sends(
                None,
                vec![float_core::SendRoute {
                    source: source_id,
                    destination: target_id,
                    gain: Db::UNITY,
                    enabled: true,
                    pre_fader: false,
                    source_output: None,
                    destination_input: None,
                }],
            )
        };
        let project = Project::new(
            meta(0xf209),
            vec![source, target],
            mixer,
            vec![MediaAsset::new(
                media_id,
                None,
                "media/proxy/prefix.wav",
                "prefix",
                MediaStorageMode::ProxyOnlyRecovered,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            MediaBuffer::new(
                Arc::<[f32]>::from(vec![0.1_f32; (frames * 2) as usize]),
                1,
                48_000,
            )
            .unwrap(),
        )]);
        let graph = GraphCompiler::new()
            .with_disabled_backends(DisabledPluginBackends::NONE)
            .compile(&project, &media, 1)
            .unwrap();
        let target_index = graph
            .tracks
            .iter()
            .position(|track| track.id == target_id)
            .unwrap();
        assert!(
            graph.tracks[target_index].staged.is_some(),
            "prefix must be staged"
        );
        assert_eq!(graph.tracks[target_index].automation.len(), 1);
        graph.tracks[target_index]
            .input_lag
            .store(input_lag, Ordering::Release);
        let mut rendered = Vec::new();
        for block in 0..(frames / 128) {
            let mut output = vec![0.0; 256];
            graph
                .render_offline_block_checked(block * 128, &mut output)
                .unwrap();
            rendered.extend(output.as_chunks::<2>().0.iter().map(|frame| frame[0]));
        }
        let quiet = rendered
            .iter()
            .copied()
            .find(|sample| sample.abs() > 1e-6)
            .expect("the staged chain must become audible");
        rendered
            .iter()
            .position(|sample| sample.abs() > quiet.abs() + 0.05)
            .expect("the makeup step must become audible")
    }
}
