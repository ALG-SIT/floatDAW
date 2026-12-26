//! v3 §2 Engine Service: CommandBus commit, compile, publish, import, and save.

impl From<crate::graph::GraphRenderFailure> for EngineServiceError {
    fn from(failure: crate::graph::GraphRenderFailure) -> Self {
        match failure {
            crate::graph::GraphRenderFailure::Processor(instance) => {
                Self::OfflinePluginProcessingFailed(instance)
            }
            crate::graph::GraphRenderFailure::LatencyChanged(instance) => {
                Self::OfflinePluginLatencyChanged(instance)
            }
            crate::graph::GraphRenderFailure::HostedChain { track, failure } => {
                Self::OfflineHostedChainFailed { track, failure }
            }
        }
    }
}

impl From<crate::runtime::GraphPublicationConflict> for EngineServiceError {
    fn from(_: crate::runtime::GraphPublicationConflict) -> Self {
        Self::GraphPublicationConflict
    }
}

/// Persistence outcome, including runtime state intentionally deferred during playback.
#[derive(Clone, Debug)]
pub struct EngineSaveResult {
    persisted: float_persist::SaveResult,
    saved_plugin_states: Vec<(float_core::PluginId, float_core::StateBlobRef)>,
    /// Service-assigned completion order, independent of project revision.
    pub capture_outcome_sequence: u64,
    /// Vendor state capture was deferred; stop and save to capture editor-only changes.
    pub plugin_state_capture_deferred: bool,
    /// At least one external plug-in's newest state could not be captured.
    pub plugin_state_capture_incomplete: bool,
    /// Instances whose previous state reference was kept because capture failed.
    pub plugin_state_capture_failed_instances: Vec<float_core::InstanceId>,
}

impl EngineSaveResult {
    /// Returns the manifest committed atomically by persistence.
    pub fn manifest(&self) -> &float_persist::CurrentManifest {
        self.persisted.manifest()
    }

    /// Returns the exact plug-in state references written with this saved project snapshot.
    pub fn saved_plugin_states(&self) -> &[(float_core::PluginId, float_core::StateBlobRef)] {
        &self.saved_plugin_states
    }
}

struct QueuedParameterEdit {
    events: Vec<BlockEvent>,
    enabled: Vec<(InstanceId, bool)>,
}

// Protect the serialized Service from slow AU/VST3 state calls. Every
// retiring target shares one budget, not one timeout per child.
const RETIRING_PLUGIN_CAPTURE_BUDGET: Duration = Duration::from_secs(2);

struct StagedEditCapture {
    _guard: crate::transport::PluginStateCaptureGuard,
    control_guard: crate::runtime::PluginControlCaptureGuard,
    captured: crate::graph::ExternalPluginStateCapture,
    commit: Option<MaintenanceCommitResult>,
    retirement: Option<RetirementCapture>,
}

struct RetirementCapture {
    instances: Vec<InstanceId>,
    blobs: Arc<HashMap<String, Vec<u8>>>,
    base_revision: ProjectRevision,
    /// The user approved losing outgoing state that cannot be restored exactly, so a
    /// later editor/vendor generation change does not refuse the publication again.
    loss_approved: bool,
}

enum CaptureProjection<'a> {
    CommittedClap(&'a [InstanceId]),
    Live,
    Recovery(&'a [InstanceId]),
    Retiring {
        instances: &'a [InstanceId],
        undo: Option<bool>,
        deadline: Option<Instant>,
        blobs: &'a mut HashMap<String, Vec<u8>>,
    },
}

fn record_capture_candidates(
    project_dir: &Path,
    revision: ProjectRevision,
    hashes: Vec<String>,
) -> Result<(), float_persist::SaveError> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .min(i64::MAX as u64) as i64;
    float_persist::record_recovery_plugin_state_candidates(
        project_dir,
        revision.get(),
        &hashes,
        timestamp,
    )
}

fn plugin_state_refs(
    project: &float_core::Project,
) -> Vec<(float_core::PluginId, float_core::StateBlobRef)> {
    project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .filter(|effect| effect.plugin_id().backend != float_core::PluginBackendKind::BuiltIn)
        .filter_map(|effect| {
            effect
                .state_ref()
                .cloned()
                .map(|state_ref| (effect.plugin_id().clone(), state_ref))
        })
        .collect()
}

/// Per-request autosave outcome. An autosave is not a manual save commit point.
#[derive(Clone, Debug)]
pub struct EngineAutosaveResult {
    /// Recovery generation selected by this request, reusing an identical latest snapshot.
    pub path: PathBuf,
    /// Service-assigned completion order, independent of caller reply scheduling.
    pub capture_outcome_sequence: u64,
    /// Opaque vendor state was deferred during playback or recording.
    pub plugin_state_capture_deferred: bool,
    /// At least one current vendor instance could not be captured.
    pub plugin_state_capture_incomplete: bool,
    /// A successful recovery autosave contains captured opaque plug-in state
    /// newer than the committed project manifest. This does not advance the
    /// live project revision or its manual-save state.
    pub recovery_ahead_of_manifest: bool,
}

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use float_core::{
    ActionId, ActionSource, Actor, AddMediaAsset, ApplyBatchResult, ApplyContext, ApplyMode,
    AutomationLaneState, AutomationTarget, Batch, Command, CommandBus, CommandError, CommandImpl,
    CommandPolicy, CommitResult, Draft, HistoryEntry, HistoryMoveResult, InstanceId,
    LoadPluginPreset, MaintenanceCommitResult, MediaId, PermissionLevel, PluginBackendKind,
    Project, ProjectError, ProjectRevision, Timestamp, TrackId, TrackParam,
};
use float_media::{ImportedMedia, MediaError, MediaImportService};
use thiserror::Error;

use crate::{
    AutomationWrite, BlockEvent, CompiledGraph, EventQueueError, GraphCompileError, GraphCompiler,
    PlaybackMedia, PlaybackRuntime, PluginHealthSnapshot, RtEvent, RtEventSender,
    RtPluginParameter, RtProcessor, RuntimeMetrics, RuntimeShutdownError, TransportControl,
    WorkerPoolConfig, WorkerPoolConstruction,
};

const MAX_EXPORT_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_EXPORT_ARTIFACT_FILES: usize = 256;

/// One stereo offline render produced by the normal graph compiler and processor.
#[derive(Clone, Debug, PartialEq)]
pub struct OfflineRender {
    /// First rendered project sample.
    pub start_sample: u64,
    /// Project timeline sample rate.
    pub sample_rate: u32,
    /// Interleaved stereo samples.
    pub samples: Vec<f32>,
    /// Bypass and unverified foreign loading warnings for this render.
    pub warnings: Vec<crate::GraphCompileWarning>,
}

/// Parameters for mixed-down or stemmed audio export.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct ExportConfig {
    /// Output file path. Its extension selects WAV, FLAC, MP3, or M4A (Apple Lossless); stem filenames keep that extension.
    pub output_path: PathBuf,
    /// Target sample rate (e.g. 44100 or 48000).
    pub target_hz: u32,
    /// PCM bit depth for WAV and FLAC (FLAC accepts 16 or 24); lossy codecs use their encoder defaults.
    pub bits_per_sample: u16,
    /// Timeline range kind ("all" or "loop").
    pub range_kind: String,
    /// Whether to export each track as an individual stem.
    pub is_stem: bool,
    /// Additional effect-tail duration after the selected timeline range.
    #[serde(default = "default_export_tail_seconds")]
    pub tail_seconds: f32,
}

fn default_export_tail_seconds() -> f32 {
    2.0
}

fn commands_are_metadata_only(commands: &[Command]) -> bool {
    !commands.is_empty()
        && commands.iter().all(|command| {
            matches!(
                command,
                Command::RenameTrack(_)
                    | Command::SetCreativeIntent(_)
                    | Command::SetCreativeIntentVector(_)
                    | Command::SetTrackGroupCollapsed(_)
                    | Command::SetClipColor(_)
                    | Command::AddMarker(_)
                    | Command::MoveMarker(_)
                    | Command::RenameMarker(_)
                    | Command::DeleteMarker(_)
                    // Harmony is reference metadata; it never changes rendered audio.
                    // ConformNotes edits notes and therefore is not listed here.
                    | Command::UpsertChord(_)
                    | Command::DeleteChord(_)
                    | Command::ReplaceChords(_)
                    | Command::UpsertKeySignature(_)
                    | Command::DeleteKeySignature(_)
            )
        })
}

fn commands_are_mix_only(commands: &[Command]) -> bool {
    !commands.is_empty()
        && commands.iter().all(|command| {
            matches!(
                command,
                Command::SetClipGain(_)
                    | Command::SetTrackParam(float_core::SetTrackParam {
                        value: float_core::TrackParam::Volume(_)
                            | float_core::TrackParam::Pan(_)
                            | float_core::TrackParam::Mute(_)
                            | float_core::TrackParam::Solo(_),
                        ..
                    })
            )
        })
}

/// Forward commands of every history entry the next undo or redo would move.
fn history_move_commands(bus: &CommandBus, undo: bool) -> Vec<Command> {
    let span = if undo {
        bus.undo_span()
    } else {
        bus.redo_span()
    };
    span.map(|span| {
        bus.history()[span]
            .iter()
            .flat_map(|entry| entry.forward_commands().iter().cloned())
            .collect()
    })
    .unwrap_or_default()
}

fn history_move_is_mix_only(bus: &CommandBus, undo: bool) -> bool {
    let span = if undo {
        bus.undo_span()
    } else {
        bus.redo_span()
    };
    span.is_some_and(|span| {
        bus.history()[span]
            .iter()
            .all(|entry| commands_are_mix_only(entry.forward_commands()))
    })
}

fn projects_differ_only_in_mix(before: &Project, after: &Project) -> bool {
    before.meta() == after.meta()
        && before.mixer() == after.mixer()
        && before.markers() == after.markers()
        && before.tracks().len() == after.tracks().len()
        && before.tracks().iter().zip(after.tracks()).all(|(a, b)| {
            a.id() == b.id()
                && a.kind() == b.kind()
                && a.name() == b.name()
                && a.chain() == b.chain()
                && a.automation() == b.automation()
                && a.clips().len() == b.clips().len()
                && a.clips().iter().zip(b.clips()).all(|(a, b)| {
                    a.id == b.id
                        && a.placement == b.placement
                        && a.extent == b.extent
                        && a.content == b.content
                        && a.fades == b.fades
                        && a.muted == b.muted
                        && a.color == b.color
                        && a.reversed == b.reversed
                })
        })
}

#[derive(Clone)]
struct ClapRestore {
    chain: Arc<float_plugin_sandbox::SandboxGainChain>,
    values: HashMap<u32, f64>,
    lanes: HashSet<u32>,
}
impl ClapRestore {
    fn check_chain(
        &self,
        chain: &Arc<float_plugin_sandbox::SandboxGainChain>,
    ) -> Result<(), EngineServiceError> {
        if !Arc::ptr_eq(&self.chain, chain) {
            return Err(if self.has_required_values() {
                EngineServiceError::ClapRestoreUnavailable
            } else {
                EngineServiceError::GraphActivationNotAdmissible
            });
        }
        Ok(())
    }

    fn has_required_values(&self) -> bool {
        self.values.keys().any(|id| !self.lanes.contains(id))
    }

    fn check_values(&self, effect: &float_core::EffectInstance) -> Result<(), EngineServiceError> {
        // Check required restores first so a lane mismatch cannot hide their refusal.
        // This does not change the order in which the accepted updates are queued.
        let required = self
            .values
            .iter()
            .filter(|(id, _)| !self.lanes.contains(id));
        let lanes = self.values.iter().filter(|(id, _)| self.lanes.contains(id));
        required
            .chain(lanes)
            .try_for_each(|(&id, &value)| self.check_value(effect, id, value))
    }

    fn check_value(
        &self,
        effect: &float_core::EffectInstance,
        parameter_id: u32,
        value: f64,
    ) -> Result<(), EngineServiceError> {
        let explicit = effect.params().get(&parameter_id.to_string()).copied();
        let actual = explicit.or_else(|| {
            self.chain
                .clap_initial_value(effect.state_ref().map(|s| s.hash.as_str()), parameter_id)
        });
        if actual != Some(value) {
            return Err(if self.lanes.contains(&parameter_id) {
                EngineServiceError::GraphActivationNotAdmissible
            } else {
                EngineServiceError::ClapRestoreUnavailable
            });
        }
        Ok(())
    }
}

type ClapRestores = HashMap<InstanceId, ClapRestore>;

fn clap_edit_effect(project: &Project, id: InstanceId) -> Option<&float_core::EffectInstance> {
    project
        .tracks()
        .iter()
        .flat_map(|t| t.chain())
        .find(|effect| effect.id() == id)
}

fn changed_clap_parameters<'a>(
    old: &'a float_core::EffectInstance,
    next: &'a float_core::EffectInstance,
) -> impl Iterator<Item = (&'a str, f64)> {
    next.params().iter().filter_map(|(key, &value)| {
        (old.params().get(key) != Some(&value)).then_some((key.as_str(), value))
    })
}

type NativeLaneRestore = (
    Arc<float_plugin_sandbox::SandboxGainChain>,
    Vec<float_plugin_sandbox::SandboxParameterEvent>,
);

#[derive(Default)]
struct ClapLaneRebuilds {
    instances: HashSet<InstanceId>,
    required: ClapRestores,
    native: HashMap<InstanceId, NativeLaneRestore>,
}

impl ClapLaneRebuilds {
    fn finish(
        &mut self,
        restores: &mut ClapRestores,
        released: &HashSet<InstanceId>,
        explicit: impl Fn(InstanceId) -> Vec<u32>,
    ) {
        for (id, plan) in restores.iter() {
            if !released.contains(id) {
                continue;
            }
            let edited = explicit(*id);
            let ids: HashSet<_> = plan
                .values
                .keys()
                .copied()
                .chain(edited.iter().copied())
                .collect();
            let overflow = ids.len() > float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS;
            if overflow {
                self.instances.insert(*id);
            }
            // A lane-only correction is obsolete when the old child is discarded.
            // A missing-key restore is not. Mixed overflow also depends on the
            // new child receiving the final explicit values.
            if self.instances.contains(id)
                && (plan.has_required_values() || (overflow && !edited.is_empty()))
            {
                self.required.insert(*id, plan.clone());
            }
        }
        restores.retain(|id, _| !self.instances.contains(id));
    }

    // Only after the last fallible commit check, before callback adoption.
    fn deliver_native(&self, graph: &CompiledGraph) {
        for (&id, (chain, events)) in &self.native {
            if graph
                .native_plugin_editor(id)
                .is_some_and(|next| Arc::ptr_eq(chain, &next.chain))
            {
                for &event in events {
                    let queued = chain.queue_native_restore(event);
                    debug_assert!(queued);
                }
            }
        }
    }
    fn check_chains(
        &self,
        project: &Project,
        graph: &CompiledGraph,
    ) -> Result<(), EngineServiceError> {
        for (&id, (chain, events)) in &self.native {
            if graph
                .native_plugin_editor(id)
                .is_some_and(|next| Arc::ptr_eq(chain, &next.chain))
                && (!events
                    .iter()
                    .all(|&event| chain.parameter_event_is_valid(event))
                    || !chain
                        .can_queue_native_restores(events.iter().map(|event| event.parameter_id)))
            {
                return Err(EngineServiceError::GraphPublicationConflict);
            }
        }
        for (id, plan) in &self.required {
            let effect =
                clap_edit_effect(project, *id).ok_or(EngineServiceError::ClapRestoreUnavailable)?;
            let state = effect.state_ref().map(|s| s.hash.as_str());
            let next = graph
                .native_plugin_editor(*id)
                .ok_or(EngineServiceError::ClapRestoreUnavailable)?;
            if !plan.chain.clap_edit_replacement_ready(state)
                || !next.chain.is_clap_child()
                || Arc::ptr_eq(&plan.chain, &next.chain)
                || next.chain.poll_health() != float_plugin_sandbox::PluginHealth::Available
                || next.chain.clap_delivery_failed()
                || next.chain.recovery_pending()
                || next.chain.reflected_state().as_ref().map(|s| s.as_deref()) != Some(state)
            {
                return Err(EngineServiceError::ClapRestoreUnavailable);
            }
            for (&parameter_id, &value) in plan
                .values
                .iter()
                .filter(|(id, _)| !plan.lanes.contains(id))
            {
                if plan.chain.clap_initial_value(state, parameter_id) != Some(value)
                    || !next.chain.parameter_event_is_valid(
                        float_plugin_sandbox::SandboxParameterEvent {
                            sample_offset: 0,
                            parameter_id,
                            value,
                        },
                    )
                    || next
                        .chain
                        .clap_initial_value(state, parameter_id)
                        .is_some_and(|actual| actual != value)
                {
                    return Err(EngineServiceError::ClapRestoreUnavailable);
                }
            }
        }
        Ok(())
    }

    fn recheck_after_activation(
        &self,
        runtime: &PlaybackRuntime,
        project: &Project,
        graph: &CompiledGraph,
    ) -> Result<(), EngineServiceError> {
        #[cfg(feature = "test-activation-publisher")]
        if !self.required.is_empty() {
            CLAP_RECHECK_PROBE.with(|probe| {
                if let Some(probe) = probe.take() {
                    probe();
                }
            });
        }
        let result = self.check_chains(project, graph);
        if result.is_err() {
            runtime.abort_retirement_activation(graph);
        }
        result
    }
}

#[cfg(feature = "test-activation-publisher")]
thread_local! {
    static CLAP_RECHECK_PROBE: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
}

#[cfg(feature = "test-activation-publisher")]
impl EngineService {
    /// Injects a single observation between activation and a mandatory CLAP check.
    #[doc(hidden)]
    pub fn set_clap_recheck_probe_for_test(probe: impl FnOnce() + 'static) {
        CLAP_RECHECK_PROBE.set(Some(Box::new(probe)));
    }
}

#[cfg(test)]
mod clap_restore_plan_tests {
    use super::*;
    use float_plugin_sandbox::{SandboxGainChain, SandboxPrepareOptions};

    fn chain() -> Arc<SandboxGainChain> {
        Arc::new(SandboxGainChain::new_with_options(
            0,
            SandboxPrepareOptions::default(),
        ))
    }

    fn restore(lane_only: bool) -> ClapRestore {
        ClapRestore {
            chain: chain(),
            values: HashMap::from([(7, -6.0)]),
            lanes: if lane_only {
                HashSet::from([7])
            } else {
                HashSet::new()
            },
        }
    }

    fn budget_plan(lanes: u32, offset: u32, missing: bool) -> ClapRestore {
        ClapRestore {
            chain: chain(),
            lanes: (offset..offset + lanes).collect(),
            values: (offset..offset + lanes)
                .chain(missing.then_some(1000))
                .map(|id| (id, 0.))
                .collect(),
        }
    }

    #[test]
    fn clap_mixed_budget_counts_distinct_ids_per_child() {
        let first = effect().id();
        let second = effect().id();
        for (lanes, explicit, missing, replaces, required) in [
            (255, vec![], false, false, false),
            (256, vec![], false, false, false),
            (257, vec![], false, true, false),
            (
                200,
                (200..256).chain([0, 255]).collect(),
                false,
                false,
                false,
            ),
            (200, (200..257).collect(), false, true, true),
            (256, vec![], true, true, true),
            (0, (0..257).collect(), false, false, false),
        ] {
            let mut restores = ClapRestores::from([
                (first, budget_plan(lanes, 0, missing)),
                (second, budget_plan(200, 2000, false)),
            ]);
            let mut decision = ClapLaneRebuilds::default();
            let released = if lanes == 0 {
                HashSet::from([second])
            } else {
                HashSet::from([first, second])
            };
            decision.finish(&mut restores, &released, |id| {
                if id == first {
                    explicit.clone()
                } else {
                    vec![]
                }
            });
            assert_eq!(
                decision.instances.contains(&first),
                replaces,
                "lanes={lanes}, edits={}",
                explicit.len()
            );
            assert_eq!(decision.required.contains_key(&first), required);
            assert_eq!(restores.contains_key(&first), !replaces);
            assert!(!decision.instances.contains(&second));
            assert!(restores.contains_key(&second));
        }
    }

    #[test]
    fn clap_mixed_budget_counts_explicit_change_that_supersedes_a_release() {
        let id = effect().id();
        let mut restores = ClapRestores::from([(id, budget_plan(0, 0, false))]);
        let mut decision = ClapLaneRebuilds::default();
        decision.finish(&mut restores, &HashSet::from([id]), |_| (0..257).collect());
        assert!(decision.required.contains_key(&id));
        assert!(restores.is_empty());
    }

    #[test]
    fn clap_mixed_budget_unknown_lane_preserves_required_restore() {
        let id = effect().id();
        let mut restores = ClapRestores::from([(id, budget_plan(0, 0, true))]);
        let mut decision = ClapLaneRebuilds {
            instances: HashSet::from([id]),
            ..Default::default()
        };
        decision.finish(&mut restores, &HashSet::from([id]), |_| vec![]);
        assert!(restores.is_empty());
        assert_eq!(
            decision.required.get(&id).map(|plan| plan.values[&1000]),
            Some(0.)
        );
    }

    #[test]
    fn clap_restore_plan_rejects_wrong_chain() {
        let plan = restore(false);
        assert!(matches!(
            plan.check_chain(&chain()),
            Err(EngineServiceError::ClapRestoreUnavailable)
        ));
        assert!(plan.check_chain(&plan.chain).is_ok());
    }

    #[test]
    fn clap_restore_plan_rejects_wrong_value() {
        let plan = restore(false);
        let mut effect = effect();
        assert!(matches!(
            plan.check_values(&effect),
            Err(EngineServiceError::ClapRestoreUnavailable)
        ));
        effect.set_param("7".into(), 3.0);
        assert!(matches!(
            plan.check_values(&effect),
            Err(EngineServiceError::ClapRestoreUnavailable)
        ));
        effect.set_param("7".into(), -6.0);
        assert!(plan.check_values(&effect).is_ok());
    }

    fn effect() -> float_core::EffectInstance {
        float_core::EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::new_v4()),
            float_core::PluginId {
                backend: PluginBackendKind::Clap,
                id: "fixture".into(),
            },
            "fixture",
            0,
        )
    }

    #[test]
    fn clap_restore_plan_lane_only_chain_mismatch_stays_busy() {
        let plan = restore(true);
        assert!(matches!(
            plan.check_chain(&chain()),
            Err(EngineServiceError::GraphActivationNotAdmissible)
        ));
        assert!(plan.check_chain(&plan.chain).is_ok());
    }

    #[test]
    fn clap_restore_plan_lane_value_mismatch_stays_busy() {
        let plan = restore(true);
        let mut effect = effect();
        assert!(matches!(
            plan.check_values(&effect),
            Err(EngineServiceError::GraphActivationNotAdmissible)
        ));
        effect.set_param("7".into(), 3.0);
        assert!(matches!(
            plan.check_values(&effect),
            Err(EngineServiceError::GraphActivationNotAdmissible)
        ));
        effect.set_param("7".into(), -6.0);
        assert!(plan.check_values(&effect).is_ok());
    }

    #[test]
    fn clap_restore_plan_checks_required_value_before_lane_value() {
        let mut plan = restore(false);
        plan.values.insert(10, 1.0);
        // Make unordered traversal visit the lane first regardless of the hash seed.
        let lane = *plan.values.keys().next().unwrap();
        plan.lanes.insert(lane);
        let required = *plan.values.keys().find(|&&id| id != lane).unwrap();
        let mut effect = effect();
        assert!(matches!(
            plan.check_values(&effect),
            Err(EngineServiceError::ClapRestoreUnavailable)
        ));
        effect.set_param(required.to_string(), plan.values[&required]);
        assert!(matches!(
            plan.check_values(&effect),
            Err(EngineServiceError::GraphActivationNotAdmissible)
        ));
        effect.set_param(lane.to_string(), plan.values[&lane]);
        assert!(plan.check_values(&effect).is_ok());
    }

    fn test_project(tracks: Vec<float_core::Track>) -> Project {
        Project::new(
            float_core::ProjectMeta::new(
                1,
                float_core::ProjectId::from_uuid(uuid::Uuid::new_v4()),
                48_000,
                float_core::TempoMap::constant(48_000, 120.0).unwrap(),
                float_core::TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            tracks,
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    #[test]
    fn clap_mixed_budget_rejects_bypassed_required_candidate() {
        let effect = effect();
        let id = effect.id();
        let target = test_project(vec![float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Audio,
            "fixture",
            Vec::new(),
            vec![effect],
            Vec::new(),
            Default::default(),
        )]);
        let graph = GraphCompiler::default()
            .compile(&test_project(vec![]), &PlaybackMedia::default(), 1)
            .unwrap();
        let decision = ClapLaneRebuilds {
            instances: HashSet::from([id]),
            required: ClapRestores::from([(id, restore(false))]),
            ..Default::default()
        };
        assert!(matches!(
            decision.check_chains(&target, &graph),
            Err(EngineServiceError::ClapRestoreUnavailable)
        ));
        assert!(
            ClapLaneRebuilds::default()
                .check_chains(&target, &graph)
                .is_ok()
        );
    }

    #[test]
    fn clap_restore_plan_only_rejects_unconsumed_required_values() {
        let project = test_project(vec![]);
        let service = EngineService::new(
            CommandBus::new(project.clone()),
            PlaybackMedia::default(),
            16,
        )
        .unwrap();
        let id = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let plan = |restore| {
            service.plan_clap_updates(&project, &project, None, HashMap::from([(id, restore)]))
        };
        assert!(matches!(
            plan(restore(false)),
            Err(EngineServiceError::ClapRestoreUnavailable)
        ));
        assert!(plan(restore(true)).unwrap().is_empty());
        let mut mixed = restore(true);
        mixed.values.insert(10, 1.0);
        assert!(matches!(
            plan(mixed),
            Err(EngineServiceError::ClapRestoreUnavailable)
        ));
        service.shutdown().unwrap();
    }
}

type ClapUpdates = Vec<(
    Arc<float_plugin_sandbox::SandboxGainChain>,
    float_plugin_sandbox::SandboxParameterEvent,
    Option<bool>, // Some(true) for lane release, Some(false) for missing key.
)>;

#[cfg(test)]
thread_local! { static FOREIGN_WRITES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
fn committed_foreign_parameter_updates(
    before: &Project,
    after: &Project,
) -> Vec<(InstanceId, String, f64)> {
    let mut updates = Vec::new();
    let previous_effects = before
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .map(|effect| (effect.id(), effect))
        .collect::<HashMap<_, _>>();
    for effect in after.tracks().iter().flat_map(|track| track.chain()) {
        if !matches!(
            effect.plugin_id().backend,
            PluginBackendKind::Vst3 | PluginBackendKind::Au
        ) {
            continue;
        }
        let Some(previous) = previous_effects.get(&effect.id()) else {
            continue;
        };
        let same_processor_identity = previous.plugin_id() == effect.plugin_id()
            && previous.stable_slot_id() == effect.stable_slot_id()
            && previous.state_ref() == effect.state_ref()
            && previous.latency_samples() == effect.latency_samples()
            && previous.media_slots() == effect.media_slots();
        if !same_processor_identity || previous.params().keys().ne(effect.params().keys()) {
            continue;
        }
        updates.extend(
            effect
                .params()
                .iter()
                .filter(|(parameter, value)| previous.params().get(*parameter) != Some(*value))
                .map(|(parameter, value)| (effect.id(), parameter.clone(), *value)),
        );
    }
    updates
}

/// Progress event emitted to UI subscribers during export.
#[derive(Clone, Debug, serde::Serialize)]
pub struct ExportProgress {
    /// Export progress from 0.0 to 1.0.
    pub progress: f32,
    /// Current track name being rendered (for stem export).
    pub current_track: Option<String>,
    /// Error message, if any.
    pub error: Option<String>,
    /// Whether the export job is finished (success or failure).
    pub done: bool,
    /// Machine-readable warnings for bypassed or otherwise degraded rendering.
    pub warnings: Vec<String>,
    /// External processors whose post-reset sample readiness could not be verified.
    pub readiness_notes: Vec<String>,
    /// True when the file has bypassed or otherwise degraded rendering.
    pub degraded: bool,
    /// Immutable identity and render snapshot for an accepted export. Present on all progress events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ExportArtifactProvenance>,
}

/// Signal selected for an exported artifact.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExportSignalScope {
    /// Full project mix through the master output.
    ProjectMix,
    /// Separate source or bus track stems.
    TrackStems,
}

/// Identity of one closed file produced by an export.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportArtifactFile {
    /// Actual output path, retained in local provenance and explicit export status.
    pub path: PathBuf,
    /// Source track for a stem, absent for the project mix.
    pub track_id: Option<TrackId>,
    /// BLAKE3 of the final closed file bytes.
    pub blake3: String,
    /// Length of the final closed file in bytes.
    pub byte_length: u64,
}

impl ExportArtifactFile {
    fn from_staged_file(
        staged_path: &Path,
        final_path: &Path,
        track_id: Option<TrackId>,
    ) -> std::io::Result<Self> {
        let mut file = std::fs::File::open(staged_path)?;
        let byte_length = file.metadata()?.len();
        let mut hasher = blake3::Hasher::new();
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        Ok(Self {
            path: final_path.to_owned(),
            track_id,
            blake3: hasher.finalize().to_hex().to_string(),
            byte_length,
        })
    }
}

/// Durable provenance for a successfully completed export.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportArtifactProvenance {
    /// Manifest schema version.
    pub schema_version: u16,
    /// Observed peak concurrently executing offline items (not configured capacity).
    #[serde(default)]
    pub peak_active_workers: usize,
    /// Unique identifier assigned before the render starts.
    pub job_id: String,
    /// Exact project identity captured with the rendered snapshot.
    pub project_id: float_core::ProjectId,
    /// Project timeline sample rate in Hz.
    pub project_sample_rate_hz: u32,
    /// Requested output sample rate in Hz.
    pub output_sample_rate_hz: u32,
    /// Requested PCM bit depth; lossy codecs use their encoder defaults.
    pub bits_per_sample: u16,
    /// Absolute normalized configured output path.
    pub output_path: PathBuf,
    /// Project revision captured on the Service thread before rendering.
    pub render_revision: u64,
    /// Selected source range start, in project samples.
    pub selected_start_sample: u64,
    /// Selected source range end before the effect tail, in project samples.
    pub selected_end_sample: u64,
    /// Rendered range end including the configured effect tail.
    pub rendered_end_sample: u64,
    /// Tail length in project samples.
    pub tail_samples: u64,
    /// Sum of project frames processed by the offline graph across produced files.
    #[serde(default)]
    pub rendered_project_frames: u64,
    /// Strict render completion manifests, one per produced file when strict export is used.
    #[serde(default)]
    pub strict_manifests: Vec<StrictExportManifest>,
    /// True when rendering completed with degraded processing.
    pub degraded: bool,
    /// Machine-readable render warnings.
    pub warnings: Vec<String>,
    /// External processors whose readiness could not be verified.
    pub readiness_notes: Vec<String>,
    /// Render signal scope.
    pub scope: ExportSignalScope,
    /// Actual files produced by this job.
    pub files: Vec<ExportArtifactFile>,
    /// Local sidecar path when durable persistence succeeded.
    pub manifest_path: Option<PathBuf>,
    /// Whether the manifest was atomically persisted.
    pub durable: bool,
}

/// Strict render evidence coupled to one actual published output file.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StrictExportManifest {
    /// Final file path represented by this evidence.
    pub path: PathBuf,
    /// Project frames processed, including project-start preroll.
    pub processed_project_frames: u64,
    /// Frames actually written to this output before sample-rate conversion.
    pub written_project_frames: u64,
    /// Full strict render manifest validated before publication.
    pub manifest: crate::recording::RenderManifest,
}

struct StrictRenderCompletion<'a> {
    request: crate::recording::RenderRequest,
    processed_project_frames: u64,
    written_project_frames: u64,
    readiness_notes: &'a [String],
    readiness_override_evidence: Option<&'a str>,
    plugin_underruns: u64,
    audit: Option<RenderAuditSnapshots>,
    expected_generation: u64,
    postoutput_non_finite_samples: u64,
}

#[derive(Clone, Debug)]
struct RenderAuditEvidence {
    before: crate::RenderAuditSnapshot,
    after: crate::RenderAuditSnapshot,
    non_finite_delta: u64,
    fallback_delta: u64,
    dropped_events_delta: u64,
}

#[derive(Clone, Debug)]
struct RenderAuditSnapshots {
    before: crate::RenderAuditSnapshot,
    after: crate::RenderAuditSnapshot,
}

fn checked_render_audit(
    before: crate::RenderAuditSnapshot,
    after: crate::RenderAuditSnapshot,
    expected_generation: u64,
    expected_sample_rate: u32,
    requested_latency_frames: u64,
) -> Result<RenderAuditEvidence, EngineServiceError> {
    let degraded = || {
        EngineServiceError::RenderContract(crate::recording::RenderError::Degraded(
            "strict export render audit is incomplete or inconsistent",
        ))
    };
    if before.generation != expected_generation
        || after.generation != expected_generation
        || before.sample_rate != expected_sample_rate
        || after.sample_rate != expected_sample_rate
        || before.latency_plan_bytes != after.latency_plan_bytes
        || before.latency_plan_hash != after.latency_plan_hash
        || before.latency_plan_hash
            != blake3::hash(&before.latency_plan_bytes)
                .to_hex()
                .to_string()
        || before.endpoint_lag_frames != after.endpoint_lag_frames
        || before.endpoint_lag_frames != Some(requested_latency_frames)
        || before.missing_plugins != 0
        || after.missing_plugins != 0
    {
        return Err(degraded());
    }
    let (Some(non_finite_before), Some(non_finite_after)) = (
        before.nonfinite_samples_before_sanitization,
        after.nonfinite_samples_before_sanitization,
    ) else {
        return Err(degraded());
    };
    let (Some(fallback_before), Some(fallback_after)) =
        (before.plugin_fallback_blocks, after.plugin_fallback_blocks)
    else {
        return Err(degraded());
    };
    let (Some(events_before), Some(events_after)) = (before.dropped_events, after.dropped_events)
    else {
        return Err(degraded());
    };
    let (Some(non_finite_delta), Some(fallback_delta), Some(dropped_events_delta)) = (
        non_finite_after.checked_sub(non_finite_before),
        fallback_after.checked_sub(fallback_before),
        events_after.checked_sub(events_before),
    ) else {
        return Err(degraded());
    };
    if non_finite_delta != 0 || fallback_delta != 0 || dropped_events_delta != 0 {
        return Err(degraded());
    }
    Ok(RenderAuditEvidence {
        before,
        after,
        non_finite_delta,
        fallback_delta,
        dropped_events_delta,
    })
}

fn render_audit_provenance(snapshot: &crate::RenderAuditSnapshot) -> serde_json::Value {
    serde_json::json!({
        "generation": snapshot.generation,
        "sample_rate": snapshot.sample_rate,
        "endpoint_lag_frames": snapshot.endpoint_lag_frames,
        "latency_plan_hash": snapshot.latency_plan_hash,
        "latency_plan_bytes": String::from_utf8_lossy(&snapshot.latency_plan_bytes),
        "nonfinite_samples_before_sanitization": snapshot.nonfinite_samples_before_sanitization,
        "missing_plugins": snapshot.missing_plugins,
        "plugin_fallback_blocks": snapshot.plugin_fallback_blocks,
        "dropped_events": snapshot.dropped_events,
    })
}

const EXPORT_MANIFEST_SUFFIX: &str = ".float-export.json";
const MAX_EXPORT_MANIFEST_RECORDS: usize = 200;
const DEFAULT_EXPORT_MANIFEST_DIR_NAME: &str = "float-daw-exports";

fn default_export_manifest_dir() -> PathBuf {
    std::env::temp_dir().join(DEFAULT_EXPORT_MANIFEST_DIR_NAME)
}

fn export_manifest_path(manifest_dir: &Path, job_id: &str) -> PathBuf {
    manifest_dir.join(format!("{job_id}{EXPORT_MANIFEST_SUFFIX}"))
}

/// Where builds before 0.5.0 wrote the manifest: beside the audio, named after it.
fn legacy_export_manifest_path(output: &Path, job_id: &str) -> PathBuf {
    let mut name = output.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{job_id}{EXPORT_MANIFEST_SUFFIX}"));
    output.with_file_name(name)
}

fn prepare_export_manifest_dir(dir: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let canonical = std::fs::canonicalize(dir)?;
    if !std::fs::metadata(&canonical)?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "export manifest directory is not a directory",
        ));
    }
    Ok(canonical)
}

fn ensure_manifest_destination_available(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "export manifest destination already exists",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn normalized_absolute_output(path: &Path) -> std::io::Result<PathBuf> {
    let file_name = path
        .file_name()
        .filter(|name| !name.is_empty())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "output path has no file name",
            )
        })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(std::fs::canonicalize(parent)?.join(file_name))
}

fn persist_export_manifest(
    sidecar: &Path,
    provenance: &ExportArtifactProvenance,
) -> std::io::Result<PathBuf> {
    let mut temp_name = sidecar.file_name().unwrap_or_default().to_os_string();
    temp_name.push(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let temp = sidecar.with_file_name(temp_name);
    let mut durable = provenance.clone();
    durable.manifest_path = Some(sidecar.to_path_buf());
    durable.durable = true;
    let bytes = serialize_bounded_export_manifest(&durable)?;
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        use std::io::Write;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    if let Err(error) = std::fs::hard_link(&temp, sidecar) {
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    let parent_sync = (|| -> std::io::Result<()> {
        let parent = sidecar.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "manifest has no parent")
        })?;
        sync_export_directory(parent)
    })();
    if let Err(error) = parent_sync {
        if same_file::is_same_file(&temp, sidecar).unwrap_or(false) {
            let _ = std::fs::remove_file(sidecar);
        }
        let _ = std::fs::remove_file(&temp);
        return Err(error);
    }
    let _ = std::fs::remove_file(&temp);
    if let Some(parent) = sidecar.parent() {
        let _ = prune_old_export_manifests(parent, sidecar, MAX_EXPORT_MANIFEST_RECORDS);
    }
    Ok(sidecar.to_path_buf())
}

fn sync_export_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    std::fs::File::open(path)?.sync_all()?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn serialize_bounded_export_manifest(
    provenance: &ExportArtifactProvenance,
) -> std::io::Result<Vec<u8>> {
    let bytes = serde_json::to_vec_pretty(provenance).map_err(std::io::Error::other)?;
    if bytes.len() > MAX_EXPORT_MANIFEST_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "export manifest exceeds the supported size limit",
        ));
    }
    Ok(bytes)
}

fn prune_old_export_manifests(
    manifest_dir: &Path,
    keep: &Path,
    max_records: usize,
) -> std::io::Result<usize> {
    let mut others: Vec<(SystemTime, std::ffi::OsString, PathBuf)> = Vec::new();
    let mut keep_present = false;
    for entry in std::fs::read_dir(manifest_dir)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(_) => continue,
        };
        let file_name = entry.file_name();
        if !file_name
            .to_string_lossy()
            .ends_with(EXPORT_MANIFEST_SUFFIX)
        {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        if path == keep {
            keep_present = true;
            continue;
        }
        let modified = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        others.push((modified, file_name, path));
    }
    let allowed_others = if keep_present {
        max_records.saturating_sub(1)
    } else {
        max_records
    };
    if others.len() <= allowed_others {
        return Ok(0);
    }
    others.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let remove_count = others.len() - allowed_others;
    let mut removed = 0;
    for (_, _, path) in others.into_iter().take(remove_count) {
        if std::fs::remove_file(path).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

fn validate_export_file_count(count: usize) -> Result<(), EngineServiceError> {
    if count == 0 {
        return Err(EngineServiceError::NoEligibleStemTracks);
    }
    if count > MAX_EXPORT_ARTIFACT_FILES {
        return Err(EngineServiceError::TooManyExportFiles);
    }
    Ok(())
}

fn map_export_manifest_error(error: std::io::Error) -> EngineServiceError {
    if error.kind() == std::io::ErrorKind::InvalidData {
        EngineServiceError::ExportManifestTooLarge
    } else {
        EngineServiceError::ExportPublication(error)
    }
}

/// Loads one explicitly named durable export manifest and verifies its output files.
///
/// This operation reads a single bounded manifest and never searches the filesystem.
pub fn recover_export_artifact(
    manifest_path: &Path,
    expected_project_id: float_core::ProjectId,
    expected_job_id: Option<&str>,
) -> Result<ExportArtifactProvenance, ExportArtifactRecoveryError> {
    let manifest_path = std::fs::canonicalize(manifest_path)?;
    let metadata = std::fs::metadata(&manifest_path)?;
    if !metadata.is_file() || metadata.len() > MAX_EXPORT_MANIFEST_BYTES as u64 {
        return Err(ExportArtifactRecoveryError::InvalidManifest);
    }
    let bytes = std::fs::read(&manifest_path)?;
    let artifact: ExportArtifactProvenance =
        serde_json::from_slice(&bytes).map_err(|_| ExportArtifactRecoveryError::InvalidManifest)?;
    let job_uuid = uuid::Uuid::parse_str(&artifact.job_id)
        .map_err(|_| ExportArtifactRecoveryError::InvalidManifest)?;
    let Some(manifest_dir) = manifest_path.parent() else {
        return Err(ExportArtifactRecoveryError::InvalidManifest);
    };
    if artifact.schema_version != 1
        || !artifact.durable
        || artifact.project_id != expected_project_id
        || expected_job_id.is_some_and(|expected| expected != artifact.job_id)
        || artifact.files.is_empty()
        || artifact.files.len() > MAX_EXPORT_ARTIFACT_FILES
        || (artifact.scope == ExportSignalScope::ProjectMix && artifact.files.len() != 1)
        || artifact.project_sample_rate_hz == 0
        || artifact.output_sample_rate_hz == 0
        || artifact.bits_per_sample == 0
        || !artifact.output_path.is_absolute()
        || artifact.output_path.as_os_str().len() > 4096
        || artifact.selected_start_sample > artifact.selected_end_sample
        || artifact.selected_end_sample > artifact.rendered_end_sample
        || artifact.tail_samples
            != artifact
                .rendered_end_sample
                .saturating_sub(artifact.selected_end_sample)
        || artifact.manifest_path.as_deref() != Some(manifest_path.as_path())
        || (export_manifest_path(manifest_dir, &job_uuid.to_string()) != manifest_path
            && legacy_export_manifest_path(&artifact.output_path, &job_uuid.to_string())
                != manifest_path)
    {
        return Err(ExportArtifactRecoveryError::InvalidManifest);
    }
    let mut seen_paths = HashSet::new();
    let mut seen_tracks = HashSet::new();
    for output in &artifact.files {
        if !output.path.is_absolute()
            || output.path.as_os_str().len() > 4096
            || output.path.parent() != artifact.output_path.parent()
            || output.blake3.len() != 64
            || !output.blake3.bytes().all(|byte| byte.is_ascii_hexdigit())
            || output.byte_length == 0
            || (artifact.scope == ExportSignalScope::ProjectMix
                && (output.track_id.is_some() || output.path != artifact.output_path))
            || (artifact.scope == ExportSignalScope::TrackStems
                && !output
                    .track_id
                    .is_some_and(|track| seen_tracks.insert(track)))
            || !seen_paths.insert(output.path.clone())
        {
            return Err(ExportArtifactRecoveryError::InvalidManifest);
        }
        let metadata = std::fs::symlink_metadata(&output.path)?;
        if !metadata.file_type().is_file() || metadata.len() != output.byte_length {
            return Err(ExportArtifactRecoveryError::FileMismatch);
        }
        if std::fs::canonicalize(&output.path)? != output.path {
            return Err(ExportArtifactRecoveryError::InvalidManifest);
        }
        let verified =
            ExportArtifactFile::from_staged_file(&output.path, &output.path, output.track_id)?;
        if verified.blake3 != output.blake3 {
            return Err(ExportArtifactRecoveryError::FileMismatch);
        }
    }
    Ok(artifact)
}

/// Failure while validating one explicitly requested export manifest.
#[derive(Debug, Error)]
pub enum ExportArtifactRecoveryError {
    /// Manifest or file could not be read.
    #[error("export artifact could not be read")]
    Io(#[from] std::io::Error),
    /// Manifest schema, identity, bounds, or path did not pass validation.
    #[error("export manifest is invalid or belongs to another project")]
    InvalidManifest,
    /// One output file no longer matches the persisted length or BLAKE3 digest.
    #[error("export output no longer matches its manifest")]
    FileMismatch,
}

#[derive(Default)]
struct ExportRenderWarnings {
    warnings: Vec<String>,
    readiness_notes: Vec<String>,
    rendered_frames: u64,
    written_frames: u64,
    plugin_underruns: u64,
    render_audit: Option<RenderAuditSnapshots>,
    postoutput_non_finite_samples: u64,
}

fn classify_export_warnings(warnings: &[crate::GraphCompileWarning]) -> ExportRenderWarnings {
    let mut classified = ExportRenderWarnings::default();
    for warning in warnings {
        let formatted = format!("{}:{}", warning.code, warning.instance_id.as_uuid());
        if matches!(
            warning.code,
            "plugin_load_readiness_unverified"
                | "plugin_offline_render_unsupported"
                | "plugin_offline_render_mode_unverified"
        ) {
            classified.readiness_notes.push(formatted);
        } else {
            classified.warnings.push(formatted);
        }
    }
    classified
}

fn export_render_request(
    start_sample: u64,
    selected_end_sample: u64,
    tail_frames: u64,
) -> Result<crate::recording::RenderRequest, EngineServiceError> {
    let start = i64::try_from(start_sample).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let end =
        i64::try_from(selected_end_sample).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    Ok(crate::recording::RenderRequest {
        start,
        end,
        preroll_start: 0,
        latency_frames: 0,
        tail: crate::recording::TailPolicy::FixedFrames(tail_frames),
    })
}

fn build_strict_export_manifest(
    project: &Project,
    media: &PlaybackMedia,
    revision: u64,
    config: &ExportConfig,
    output_file: &ExportArtifactFile,
    completion: StrictRenderCompletion<'_>,
) -> Result<StrictExportManifest, EngineServiceError> {
    use crate::recording::{
        PluginIdentity, Readiness, RenderManifest, StemMode, TailPolicy, validate_completion,
    };
    if config.target_hz != project.meta().sample_rate()
        || config
            .output_path
            .extension()
            .and_then(|extension| extension.to_str())
            != Some("wav")
        || !matches!(config.bits_per_sample, 16 | 24 | 32)
        || config.is_stem
        || project.tracks().iter().any(|track| {
            !track.automation().is_empty()
                || track.kind() == float_core::TrackKind::Midi
                || track
                    .clips()
                    .iter()
                    .any(|clip| matches!(clip.content, float_core::ClipContent::Midi(_)))
        })
    {
        return Err(EngineServiceError::RenderContract(
            crate::recording::RenderError::Degraded(
                "strict export lacks observable event, stem, or resampling contract",
            ),
        ));
    }
    if project
        .tracks()
        .iter()
        .flat_map(|track| track.chain())
        .any(|effect| effect.plugin_id().backend != PluginBackendKind::BuiltIn)
    {
        return Err(EngineServiceError::RenderContract(
            crate::recording::RenderError::Degraded(
                "strict export cannot observe external processor binary and state identity",
            ),
        ));
    }
    if project
        .tracks()
        .iter()
        .any(|track| !track.chain().is_empty())
    {
        return Err(EngineServiceError::RenderContract(
            crate::recording::RenderError::Degraded(
                "strict export cannot observe pre-sanitization non-finite counters for processor graphs",
            ),
        ));
    }
    let request = completion.request;
    let processed_project_frames = completion.processed_project_frames;
    let written_project_frames = completion.written_project_frames;
    let readiness_notes = completion.readiness_notes;
    let readiness_override_evidence = completion.readiness_override_evidence;
    let plugin_underruns = completion.plugin_underruns;
    request.plan().map_err(EngineServiceError::RenderContract)?;
    let audit = completion.audit.ok_or(EngineServiceError::RenderContract(
        crate::recording::RenderError::Degraded("strict export render audit is unavailable"),
    ))?;
    let audit = checked_render_audit(
        audit.before,
        audit.after,
        completion.expected_generation,
        project.meta().sample_rate(),
        request.latency_frames,
    )?;
    let project_bytes = float_persist::serialize_project_json(
        project,
        ProjectRevision::new(revision),
        env!("CARGO_PKG_VERSION"),
    )
    .map_err(|_| {
        EngineServiceError::RenderContract(crate::recording::RenderError::InvalidManifest)
    })?;
    let project_hash = blake3::hash(&project_bytes).to_hex().to_string();
    let latency_plan_hash = blake3::hash(&audit.after.latency_plan_bytes)
        .to_hex()
        .to_string();
    let lock_hash = blake3::hash(include_bytes!("../../../Cargo.lock"))
        .to_hex()
        .to_string();
    let executable_hash = std::env::current_exe()
        .ok()
        .and_then(|path| std::fs::read(path).ok())
        .map(|bytes| blake3::hash(&bytes).to_hex().to_string())
        .ok_or(EngineServiceError::RenderContract(
            crate::recording::RenderError::Degraded("engine executable identity unavailable"),
        ))?;
    let mut media_hashes = Vec::new();
    for asset in project.pool() {
        let buffer = media
            .get(&asset.id())
            .ok_or(EngineServiceError::RenderContract(
                crate::recording::RenderError::Unavailable,
            ))?;
        if !buffer.is_resident() {
            return Err(EngineServiceError::RenderContract(
                crate::recording::RenderError::Degraded(
                    "strict export cannot attest streaming media read-ahead underruns",
                ),
            ));
        }
        let mut hasher = blake3::Hasher::new();
        for sample in buffer.samples() {
            if !sample.is_finite() || sample.abs() > 1.0 {
                return Err(EngineServiceError::RenderContract(
                    crate::recording::RenderError::Degraded(
                        "strict export requires finite normalized resident source samples",
                    ),
                ));
            }
            hasher.update(&sample.to_le_bytes());
        }
        let digest = hasher.finalize().to_hex().to_string();
        media_hashes.push(format!("{}:playback_blake3:{digest}", asset.id().as_uuid()));
    }
    media_hashes.sort();
    let mut plugins = Vec::new();
    for effect in project.tracks().iter().flat_map(|track| track.chain()) {
        let state = serde_json::to_vec(effect).map_err(|_| {
            EngineServiceError::RenderContract(crate::recording::RenderError::InvalidManifest)
        })?;
        plugins.push(PluginIdentity {
            format: "float_builtin".to_owned(),
            vendor: "Float".to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            binary_hash: format!("blake3:{executable_hash}"),
            abi: "float-engine-built-in-processor".to_owned(),
            state_hash: format!("blake3:{}", blake3::hash(&state).to_hex()),
        });
    }
    let mut provenance = BTreeMap::new();
    provenance.insert(
        "engine_executable_blake3".to_owned(),
        executable_hash.clone(),
    );
    provenance.insert(
        "plan_hash_basis".to_owned(),
        "compiled_graph_latency_plan_bytes_v1".to_owned(),
    );
    provenance.insert(
        "latency_plan_hash_basis".to_owned(),
        "compiled_graph_latency_plan_bytes_v1".to_owned(),
    );
    provenance.insert(
        "render_audit_generation".to_owned(),
        audit.after.generation.to_string(),
    );
    provenance.insert(
        "render_audit_sample_rate_hz".to_owned(),
        audit.after.sample_rate.to_string(),
    );
    provenance.insert(
        "render_audit_endpoint_lag_frames".to_owned(),
        audit.after.endpoint_lag_frames.unwrap().to_string(),
    );
    provenance.insert(
        "render_audit_latency_plan_bytes".to_owned(),
        String::from_utf8_lossy(&audit.after.latency_plan_bytes).into_owned(),
    );
    provenance.insert(
        "render_audit_before".to_owned(),
        serde_json::to_string(&render_audit_provenance(&audit.before)).map_err(|_| {
            EngineServiceError::RenderContract(crate::recording::RenderError::InvalidManifest)
        })?,
    );
    provenance.insert(
        "render_audit_after".to_owned(),
        serde_json::to_string(&render_audit_provenance(&audit.after)).map_err(|_| {
            EngineServiceError::RenderContract(crate::recording::RenderError::InvalidManifest)
        })?,
    );
    provenance.insert(
        "render_audit_non_finite_delta".to_owned(),
        audit.non_finite_delta.to_string(),
    );
    provenance.insert(
        "render_audit_fallback_delta".to_owned(),
        audit.fallback_delta.to_string(),
    );
    provenance.insert(
        "render_audit_dropped_events_delta".to_owned(),
        audit.dropped_events_delta.to_string(),
    );
    provenance.insert(
        "render_audit_postoutput_non_finite_samples".to_owned(),
        completion.postoutput_non_finite_samples.to_string(),
    );
    provenance.insert(
        "project_hash_basis".to_owned(),
        "float-persist serialized project snapshot at captured revision and app version".to_owned(),
    );
    provenance.insert(
        "project_id".to_owned(),
        project.meta().project_id().as_uuid().to_string(),
    );
    provenance.insert(
        "processed_project_frames".to_owned(),
        processed_project_frames.to_string(),
    );
    provenance.insert(
        "written_project_frames".to_owned(),
        written_project_frames.to_string(),
    );
    provenance.insert(
        "target_sample_rate_hz".to_owned(),
        config.target_hz.to_string(),
    );
    provenance.insert(
        "compiler_identity".to_owned(),
        "rustc identity unavailable at runtime".to_owned(),
    );
    let mut overrides = Vec::new();
    if let Some(evidence) = readiness_override_evidence {
        overrides.push(format!("readiness_override:{evidence}"));
    }
    let range_start = request.start;
    let range_end = request.end;
    let manifest = RenderManifest {
        project_revision: revision,
        project_semantic_hash: format!("blake3:{project_hash}"),
        plan_hash: format!("blake3:{latency_plan_hash}"),
        engine_build: format!(
            "float-engine {} executable blake3:{executable_hash}",
            env!("CARGO_PKG_VERSION")
        ),
        compiler_and_dependency_lock: format!(
            "rustc identity unavailable at runtime; Cargo.lock blake3:{lock_hash}"
        ),
        os: std::env::consts::OS.to_owned(),
        isa_and_simd_policy: format!(
            "target {}; runtime SIMD dispatch identity unavailable",
            std::env::consts::ARCH
        ),
        sample_rate: config.target_hz,
        channel_layout: vec!["left".to_owned(), "right".to_owned()],
        internal_precision: "f32".to_owned(),
        process_mode: "offline graph, fixed block processing".to_owned(),
        quantum: OFFLINE_RENDER_BLOCK_FRAMES as u32,
        range_start,
        range_end,
        preroll_policy: "process from project sample zero and trim to selected range".to_owned(),
        latency_plan_hash: format!("blake3:{latency_plan_hash}"),
        tail_policy: TailPolicy::FixedFrames(request.tail.frames()),
        stem_mode: StemMode::MixContribution,
        stem_reconstruction_guaranteed: false,
        plugin_identities: plugins
            .iter()
            .map(|plugin| format!("{}:{}", plugin.format, plugin.binary_hash))
            .collect(),
        plugins,
        media_hashes,
        missing_assets: Vec::new(),
        readiness: if readiness_notes.is_empty() {
            vec![Readiness::ReadyConfirmed]
        } else {
            vec![Readiness::ReadyUnconfirmed]
        },
        readiness_evidence: if readiness_notes.is_empty() {
            vec!["all referenced playback buffers were present and content-hashed".to_owned()]
        } else {
            readiness_notes.to_vec()
        },
        readiness_override: readiness_override_evidence.is_some(),
        readiness_override_evidence: readiness_override_evidence.map(str::to_owned),
        fallback_intervals: Vec::new(),
        dropped_events: audit.dropped_events_delta,
        plugin_underruns,
        event_loss: audit.dropped_events_delta != 0,
        non_finite_samples: audit.non_finite_delta,
        xrun_count: 0,
        output_frames: written_project_frames,
        output_hash: Some(format!("blake3:{}", output_file.blake3)),
        output_format: output_file
            .path
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or("unknown")
            .to_owned(),
        completion_status: "completed".to_owned(),
        provenance,
        random_seed: Some("no random seed used by the supported built-in graph".to_owned()),
        dither_policy: if config.bits_per_sample == 16 {
            "TPDF, deterministic seed 12345"
        } else {
            "none"
        }
        .to_owned(),
        warnings: Vec::new(),
        overrides,
    };
    validate_completion(&manifest, written_project_frames)
        .map_err(EngineServiceError::RenderContract)?;
    Ok(StrictExportManifest {
        path: output_file.path.clone(),
        processed_project_frames,
        written_project_frames,
        manifest,
    })
}

#[allow(clippy::too_many_arguments)]
fn render_export_graph(
    offline_graph: &Mutex<Option<OfflineGraphCache>>,
    compiler: &GraphCompiler,
    project: &Project,
    media: &PlaybackMedia,
    generation: u64,
    request: crate::recording::RenderRequest,
    config: &ExportConfig,
    output_path: &Path,
    progress_base: f32,
    progress_span: f32,
    current_track: Option<&str>,
    master_sum_target: Option<TrackId>,
    progress_callback: &dyn Fn(ExportProgress),
    cancelled: &AtomicBool,
) -> Result<ExportRenderWarnings, EngineServiceError> {
    request.plan().map_err(EngineServiceError::RenderContract)?;
    progress_callback(ExportProgress {
        progress: progress_base,
        current_track: current_track.map(str::to_owned),
        error: None,
        done: false,
        warnings: Vec::new(),
        readiness_notes: Vec::new(),
        degraded: false,
        artifact: None,
    });
    with_offline_graph_cancellable(
        offline_graph,
        compiler,
        project,
        media,
        (generation, request.preroll_start..request.end),
        OfflineGraphRenderContext {
            export: true,
            cancelled,
            master_sum_target,
        },
        |graph| {
            graph.set_offline_source_end(request.end);
            let blocked = unavailable_export_plugins(graph, project, master_sum_target);
            let master_sum_target = master_sum_target
                .map(|track_id| {
                    graph
                        .output_index_for_track(track_id)
                        .ok_or(EngineServiceError::OfflineRenderTargetMissing(track_id))
                })
                .transpose()?;
            if !blocked.is_empty() {
                return Err(EngineServiceError::ExportPluginsUnavailable(blocked));
            }
            if config.is_stem {
                graph.select_stem_sources(master_sum_target);
            }
            let mut render_warnings = classify_export_warnings(graph.warnings());
            let audit_before = graph.render_audit();
            // PDC aligns parallel paths but does not remove endpoint delay. The
            // private graph is prepared now, so use its actual final output lag.
            let mut request = request;
            request.latency_frames = match audit_before.endpoint_lag_frames {
                Some(frames) => frames,
                None if project.tracks().is_empty() => 0,
                None => {
                    return Err(EngineServiceError::RenderContract(
                        crate::recording::RenderError::Degraded(
                            "export endpoint latency is unavailable",
                        ),
                    ));
                }
            };
            let render_plan = request.plan().map_err(EngineServiceError::RenderContract)?;
            let start_sample = u64::try_from(render_plan.process_start)
                .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
            let end_sample = u64::try_from(render_plan.process_end)
                .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
            let process_frames = end_sample.saturating_sub(start_sample);
            let total_frames = render_plan.output_frames;
            if process_frames < render_plan.trim_start_frames
                || process_frames - render_plan.trim_start_frames != total_frames
            {
                return Err(EngineServiceError::RenderContract(
                    crate::recording::RenderError::LengthMismatch,
                ));
            }
            let total_blocks = process_frames
                .div_ceil(OFFLINE_RENDER_BLOCK_FRAMES as u64)
                .max(1);
            let progress_stride = total_blocks.div_ceil(200).max(1);
            let _frames_as_usize = usize::try_from(process_frames)
                .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
            let mut writer = float_media::StreamingAudioExporter::create(
                output_path,
                2,
                project.meta().sample_rate(),
                config.target_hz,
                config.bits_per_sample,
            )?;
            let mut block = [0.0_f32; OFFLINE_RENDER_BLOCK_FRAMES * 2];
            let health_before = graph.plugin_health();
            graph.start_processing();
            let render_result: Result<(), EngineServiceError> = (|| {
                let mut processed_frames = 0_u64;
                let mut written_frames = 0_u64;
                let mut non_finite_samples = 0_u64;
                for block_index in 0..total_blocks {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(EngineServiceError::ExportCancelled);
                    }
                    let block_start = start_sample
                        .saturating_add(block_index * OFFLINE_RENDER_BLOCK_FRAMES as u64);
                    let block_frames = (process_frames
                        - block_index * OFFLINE_RENDER_BLOCK_FRAMES as u64)
                        .min(OFFLINE_RENDER_BLOCK_FRAMES as u64)
                        as usize;
                    graph
                        .render_offline_block_checked_with_target(
                            block_start,
                            &mut block[..block_frames * 2],
                            master_sum_target,
                        )
                        .map_err(EngineServiceError::from)?;
                    processed_frames = processed_frames.checked_add(block_frames as u64).ok_or(
                        EngineServiceError::RenderContract(
                            crate::recording::RenderError::ArithmeticOverflow,
                        ),
                    )?;
                    let rendered = &block[..block_frames * 2];
                    non_finite_samples = non_finite_samples.saturating_add(
                        rendered.iter().filter(|sample| !sample.is_finite()).count() as u64,
                    );
                    let block_end = block_start.saturating_add(block_frames as u64);
                    let write_start =
                        block_start.max(start_sample.saturating_add(render_plan.trim_start_frames));
                    let write_end = block_end.min(end_sample);
                    if write_end > write_start {
                        let first = usize::try_from(write_start - block_start)
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                        let frames = usize::try_from(write_end - write_start)
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
                        writer.write_interleaved(&rendered[first * 2..(first + frames) * 2])?;
                        written_frames = written_frames
                            .checked_add(frames as u64)
                            .ok_or(GraphCompileError::InvalidTimelineRange)?;
                    }
                    if block_index % progress_stride == 0 || block_index + 1 == total_blocks {
                        progress_callback(ExportProgress {
                            progress: progress_base
                                + progress_span * ((block_index + 1) as f32 / total_blocks as f32),
                            current_track: current_track.map(str::to_owned),
                            error: None,
                            done: false,
                            warnings: render_warnings.warnings.clone(),
                            readiness_notes: render_warnings.readiness_notes.clone(),
                            degraded: !render_warnings.warnings.is_empty(),
                            artifact: None,
                        });
                    }
                }
                if processed_frames != process_frames || written_frames != total_frames {
                    return Err(EngineServiceError::RenderContract(
                        crate::recording::RenderError::LengthMismatch,
                    ));
                }
                writer.finalize()?;
                render_warnings.rendered_frames = processed_frames;
                render_warnings.written_frames = written_frames;
                if non_finite_samples != 0 {
                    render_warnings.postoutput_non_finite_samples = non_finite_samples;
                    render_warnings
                        .warnings
                        .push(format!("non_finite_samples:{non_finite_samples}"));
                }
                Ok(())
            })();
            graph.stop_processing();
            render_result?;
            let audit_after = graph.render_audit();
            render_warnings.render_audit = Some(RenderAuditSnapshots {
                before: audit_before,
                after: audit_after,
            });
            let health_after = graph.plugin_health();
            let before = health_before
                .into_iter()
                .map(|item| (item.instance_id, item.underruns))
                .collect::<HashMap<_, _>>();
            for item in health_after {
                let delta = item
                    .underruns
                    .saturating_sub(before.get(&item.instance_id).copied().unwrap_or(0));
                render_warnings.plugin_underruns = render_warnings
                    .plugin_underruns
                    .checked_add(delta)
                    .ok_or(EngineServiceError::RenderContract(
                        crate::recording::RenderError::ArithmeticOverflow,
                    ))?;
                if delta != 0 {
                    render_warnings.warnings.push(format!(
                        "plugin_underrun:{}:{delta}",
                        item.instance_id.as_uuid()
                    ));
                }
            }
            Ok(render_warnings)
        },
    )
}

// All files and backups live in one UUID-owned directory on the output
// filesystem. Rendering never opens a destination; publication is reversible.
struct StemExportPublication {
    directory: PathBuf,
    recovery_id: String,
    files: Vec<StemExportFile>,
    committed: bool,
    retain_for_recovery: bool,
}

struct StemExportFile {
    staged: PathBuf,
    destination: PathBuf,
    backup: Option<PathBuf>,
    published: bool,
}

impl StemExportPublication {
    #[cfg(test)]
    fn new(output_path: &Path) -> std::io::Result<Self> {
        Self::new_for_recovery_id(output_path, &uuid::Uuid::new_v4().to_string())
    }

    fn new_for_recovery_id(output_path: &Path, recovery_id: &str) -> std::io::Result<Self> {
        let parent = output_path
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let directory = parent.join(format!(".float-stem-export-{recovery_id}"));
        std::fs::create_dir(&directory)?;
        Ok(Self {
            directory,
            recovery_id: recovery_id.to_owned(),
            files: Vec::new(),
            committed: false,
            retain_for_recovery: false,
        })
    }

    fn stage(&mut self, destination: PathBuf) -> PathBuf {
        let extension = destination
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or("wav");
        let staged = self
            .directory
            .join(format!("render-{}.{}", self.files.len(), extension));
        self.files.push(StemExportFile {
            staged: staged.clone(),
            destination,
            backup: None,
            published: false,
        });
        staged
    }

    #[cfg(test)]
    fn publish(&mut self, cancelled: &AtomicBool) -> Result<(), EngineServiceError> {
        self.publish_for_manifest(cancelled)?;
        self.commit();
        Ok(())
    }

    fn publish_for_manifest(&mut self, cancelled: &AtomicBool) -> Result<(), EngineServiceError> {
        self.publish_uncommitted_with(
            cancelled,
            |_| {},
            |staged, probe| {
                std::fs::hard_link(staged, probe)?;
                std::fs::remove_file(probe)
            },
        )
    }

    fn commit(&mut self) {
        self.committed = true;
    }

    #[cfg(test)]
    fn publish_with(
        &mut self,
        cancelled: &AtomicBool,
        after_file: impl FnMut(usize),
    ) -> Result<(), EngineServiceError> {
        self.publish_with_support_check(cancelled, after_file, |staged, probe| {
            std::fs::hard_link(staged, probe)?;
            std::fs::remove_file(probe)
        })
    }

    #[cfg(test)]
    fn publish_with_support_check(
        &mut self,
        cancelled: &AtomicBool,
        after_file: impl FnMut(usize),
        support_check: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), EngineServiceError> {
        self.publish_uncommitted_with(cancelled, after_file, support_check)?;
        self.commit();
        Ok(())
    }

    fn publish_uncommitted_with(
        &mut self,
        cancelled: &AtomicBool,
        mut after_file: impl FnMut(usize),
        support_check: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), EngineServiceError> {
        if cancelled.load(Ordering::Acquire) {
            return Err(EngineServiceError::ExportCancelled);
        }
        // Both publication and restoration require hard links. Refuse a
        // filesystem without that capability before moving any existing output.
        if let Some(first) = self.files.first() {
            support_check(&first.staged, &self.directory.join("probe-hardlink"))
                .map_err(EngineServiceError::ExportPublication)?;
        }
        for (index, file) in self.files.iter_mut().enumerate() {
            if cancelled.load(Ordering::Acquire) {
                return Err(EngineServiceError::ExportCancelled);
            }
            match std::fs::symlink_metadata(&file.destination) {
                Ok(metadata) => {
                    if !metadata.file_type().is_file() {
                        return Err(EngineServiceError::ExportPublication(
                            std::io::Error::other("stem destination is not a regular file"),
                        ));
                    }
                    let backup = self.directory.join(format!("backup-{index}"));
                    std::fs::rename(&file.destination, &backup)
                        .map_err(EngineServiceError::ExportPublication)?;
                    file.backup = Some(backup);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(EngineServiceError::ExportPublication(error)),
            }
            // Hard-link publication refuses a destination created concurrently;
            // it never truncates or replaces that file.
            std::fs::hard_link(&file.staged, &file.destination)
                .map_err(EngineServiceError::ExportPublication)?;
            file.published = true;
            after_file(index);
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(EngineServiceError::ExportCancelled);
        }
        Ok(())
    }

    fn rollback(&mut self) -> std::io::Result<()> {
        let mut first_error = None;
        for file in self.files.iter_mut().rev() {
            let result = (|| -> std::io::Result<()> {
                if file.published {
                    match same_file::is_same_file(&file.staged, &file.destination) {
                        Ok(true) => std::fs::remove_file(&file.destination)?,
                        Ok(false) => {
                            return Err(std::io::Error::other(
                                "stem destination was replaced by another writer",
                            ));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error),
                    }
                    file.published = false;
                }
                if let Some(backup) = &file.backup {
                    // Restore without replacing a concurrent writer's file. If it
                    // cannot be restored, Drop retains the owned backup directory.
                    std::fs::hard_link(backup, &file.destination)?;
                    std::fs::remove_file(backup)?;
                    file.backup = None;
                }
                Ok(())
            })();
            if let Err(error) = result {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    fn rollback_after_failure(&mut self, export_error: EngineServiceError) -> EngineServiceError {
        match self.rollback() {
            Ok(()) => export_error,
            Err(rollback_error) => {
                self.retain_for_recovery = true;
                EngineServiceError::ExportRollbackIncomplete {
                    export_error: Box::new(export_error),
                    rollback_error,
                    recovery_id: self.recovery_id.clone(),
                }
            }
        }
    }
}

impl Drop for StemExportPublication {
    fn drop(&mut self) {
        if self.committed || (!self.retain_for_recovery && self.rollback().is_ok()) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }
}

/// Peak bytes plus the source interval actually covered after media-bound clamping.
#[derive(Clone, Debug, PartialEq)]
pub struct PeakQueryResult {
    /// Number of channels in the source media.
    pub channels: u16,
    /// Interleaved little-endian min/max f32 pairs.
    pub data: Vec<u8>,
    /// First covered source frame.
    pub start_frame: u64,
    /// Exclusive covered source frame.
    pub end_frame: u64,
    /// Whether the requested interval was clamped to available media.
    pub clamped: bool,
}

/// Integrated Phase 0 Service error.
#[derive(Debug, Error)]
pub enum EngineServiceError {
    /// Float Core rejected the transaction.
    #[error(transparent)]
    Command(#[from] CommandError),
    /// Project resampling failed.
    #[error(transparent)]
    Project(#[from] ProjectError),
    /// The committed snapshot could not produce a playable graph.
    #[error(transparent)]
    Graph(#[from] GraphCompileError),
    /// Media import failed before Core registration.
    #[error(transparent)]
    Media(#[from] MediaError),
    /// Atomic project save failed.
    #[error(transparent)]
    Save(#[from] float_persist::SaveError),
    /// Runtime shutdown ordering was violated.
    #[error(transparent)]
    RuntimeShutdown(#[from] RuntimeShutdownError),
    /// `apply_batch` requires an execute context; proposals remain Core-owned.
    #[error("EngineService apply_batch requires ApplyMode::Execute")]
    ExecuteContextRequired,
    /// No processor source matches the callback's actual graph; nothing was committed.
    #[error("graph publication conflicts with the callback's actual active graph")]
    GraphPublicationConflict,
    /// A native editor gesture's target parameter, preset lineage, or processor changed.
    #[error("native plug-in parameter gesture conflicts with a newer edit")]
    PluginEditorGestureConflict,
    /// Undo and redo cannot move past a native edit that has not reached history yet.
    #[error("finish the active native plug-in edit before undo or redo")]
    PluginEditorGesturePending,
    /// A rebuilding edit cannot discard live state when capture is busy or incomplete.
    #[error(
        "stop transport and finish native plug-in edits before retrying; live plug-in state could not be captured"
    )]
    PluginStateCaptureRequired,
    /// The explicit approval endpoint cannot apply an unrelated safe batch.
    #[error("the batch does not contain an edit eligible for destructive confirmation")]
    NoConfirmationTarget,
    /// An external CLAP plug-in cannot be inserted: the engine does not host it yet, so
    /// it would play as passthrough. Nothing was committed.
    #[error(
        "CLAP plug-in {plugin_id} cannot be inserted yet: the engine does not host external CLAP plug-ins"
    )]
    ClapPluginNotHosted {
        /// Descriptor id of the first refused plug-in, without the `clap:` prefix.
        plugin_id: String,
    },
    /// A device block-size candidate could not safely adopt the live helpers.
    #[error("plug-in block size {frames} cannot be admitted; the previous graph remains active")]
    PluginBlockSizeNotAdmissible {
        /// Requested processing quantum in audio frames.
        frames: usize,
    },
    /// Event validation or queueing failed.
    #[error(transparent)]
    Event(#[from] EventQueueError),
    /// Another export already owns the bounded streaming encoder.
    #[error("an audio export is already active")]
    ExportAlreadyActive,
    /// A stem export requires at least one eligible source or bus track.
    #[error("stem export requires at least one Audio, Midi, or Bus track")]
    NoEligibleStemTracks,
    /// A stem export would exceed the recovery format's supported file count.
    #[error("stem export exceeds the 256-file limit")]
    TooManyExportFiles,
    /// Export provenance would exceed the recovery format's supported size.
    #[error("export metadata exceeds the 1 MiB limit")]
    ExportManifestTooLarge,
    /// Stem staging or publication failed before all outputs were published.
    #[error("stem export files could not be published")]
    ExportPublication(#[source] std::io::Error),
    /// An export failed and rollback could not restore every prior output.
    #[error("{export_error}; rollback incomplete ({rollback_error}); recovery id {recovery_id}")]
    ExportRollbackIncomplete {
        /// Original error that triggered rollback.
        export_error: Box<EngineServiceError>,
        /// First error encountered while restoring previous outputs.
        rollback_error: std::io::Error,
        /// Export job identifier used by the retained output-near recovery directory.
        recovery_id: String,
    },
    /// Current native state could not be captured; exporting stale state is forbidden.
    #[error(
        "export plug-in state capture failed for {0:?}; stop playback and retry after recovery"
    )]
    ExportPluginStateCaptureFailed(Vec<InstanceId>),
    /// The caller cancelled the active export between render blocks.
    #[error("audio export cancelled")]
    ExportCancelled,
    /// Offline graph/render capacity is occupied by another operation.
    #[error("offline render is busy; retry later")]
    OfflineRenderBusy,
    /// The strict render contract rejected an invalid plan or completion.
    #[error("strict render contract failed: {0:?}")]
    RenderContract(crate::recording::RenderError),
    /// The dedicated offline render worker has stopped unexpectedly.
    #[error("offline render worker is unavailable")]
    OfflineRenderWorkerUnavailable,
    /// A retained helper is still busy; the edit was not committed.
    #[error("audio graph activation is busy; retry the edit")]
    GraphActivationNotAdmissible,
    /// A required live CLAP history restore no longer has a matching child or value.
    #[error(
        "The previous CLAP plug-in value cannot be restored during playback. Nothing was changed. Stop playback, then try the same operation again. An updated plug-in may still be unavailable afterward."
    )]
    ClapRestoreUnavailable,
    /// A completed helper receipt cannot authorize handoff; waiting alone cannot repair it.
    #[error(
        "audio graph activation requires plug-in recovery; stop playback and save the project before retrying the edit; reopen the project if recovery remains incomplete"
    )]
    GraphActivationRecoveryRequired,
    /// The bounded stopped-only plug-in capture is occupied by another snapshot.
    #[error("plug-in state capture is busy; retry after the current save finishes")]
    PluginCaptureBusy,
    /// The project is frozen while a warm-open handoff settles its final snapshot.
    #[error("project editing is temporarily paused for the project handoff")]
    ProjectEditsFrozen,
    /// An import attempted to replace an already registered playback media identifier.
    #[error("imported media identifier is already registered: {0:?}")]
    ImportedMediaAlreadyRegistered(MediaId),
    /// Another handoff already owns the project edit gate.
    #[error("project edit gate is already held")]
    ProjectEditGateAlreadyHeld,
    /// A save is still applying a captured state snapshot, so the handoff must retry later.
    #[error("a project save is still settling; retry the handoff after it completes")]
    ProjectEditGateBusy,
    /// The old process has sealed project writes immediately before releasing its session lease.
    #[error("project writes are sealed while the project handoff completes")]
    ProjectWritesSealed,
    /// The dedicated plug-in capture worker could not accept an acquisition.
    #[error("plug-in state capture worker is unavailable")]
    PluginCaptureWorkerUnavailable,
    /// A sandboxed processor did not recover before offline rendering could start.
    #[error("offline plug-in {0:?} did not become ready before the timeout")]
    OfflinePluginNotReady(InstanceId),
    /// A sandboxed processor reported another latency than the offline graph uses.
    #[error("offline plug-in {0:?} changed its latency while rendering")]
    OfflinePluginLatencyChanged(InstanceId),
    /// A sandboxed processor failed during a checked offline render block.
    #[error("offline plug-in {0:?} failed while rendering")]
    OfflinePluginProcessingFailed(InstanceId),
    /// A retained chain failed without an identifiable guilty processor.
    #[error("offline retained chain on track {track:?} failed: {failure:?}")]
    OfflineHostedChainFailed {
        /// Track owning the chain.
        track: TrackId,
        /// Fixed-size adapter failure.
        failure: float_clap_host_adapter::RetainedChainFailure,
    },
    /// The selected bus stem target was absent from the compiled offline graph.
    #[error("offline stem target {0:?} is missing from the compiled graph")]
    OfflineRenderTargetMissing(TrackId),
    /// The live MIDI reset target no longer exists in the current graph.
    #[error("live MIDI reset target {0:?} is missing from the current graph")]
    LiveMidiResetTargetMissing(TrackId),
    /// Plug-ins that would sound in the export could not start; nothing was written.
    #[error(
        "export_plugins_unavailable: {}",
        .0.iter()
            .map(|plugin| format!("\"{}\" [{}]", plugin.track, plugin.instance.as_uuid()))
            .collect::<Vec<_>>()
            .join(", ")
    )]
    ExportPluginsUnavailable(Vec<UnavailableExportPlugin>),
}

impl From<crate::ActivationDeferredReason> for EngineServiceError {
    fn from(reason: crate::ActivationDeferredReason) -> Self {
        match reason {
            crate::ActivationDeferredReason::RecreateRequired => {
                Self::GraphActivationRecoveryRequired
            }
            crate::ActivationDeferredReason::Busy
            | crate::ActivationDeferredReason::HelperTimeout => Self::GraphActivationNotAdmissible,
        }
    }
}

/// A plug-in that blocked an export because it could not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnavailableExportPlugin {
    /// Track holding the plug-in.
    pub track: String,
    /// Plug-in instance.
    pub instance: InstanceId,
    /// Project plug-in identifier.
    pub plugin_id: String,
    /// Graph warning or health code.
    pub reason: &'static str,
}

/// Enabled plug-ins on tracks that reach the output (mute, solo and pre-fader
/// routes as the graph applies them) that the compiled graph could not
/// start. Exporting without them would write a different mix than playback,
/// so an export stops instead (2026-10-12 user decision).
fn unavailable_export_plugins(
    graph: &CompiledGraph,
    project: &Project,
    master_sum_target: Option<TrackId>,
) -> Vec<UnavailableExportPlugin> {
    let health = graph.plugin_health();
    let mut failed: Vec<(InstanceId, &'static str)> = graph
        .warnings()
        .iter()
        .filter(|warning| {
            matches!(
                warning.code,
                "plugin_unavailable" | "plugin_instantiate_failed" | "plugin_state_load_failed"
            )
        })
        .map(|warning| (warning.instance_id, warning.code))
        .chain(health.iter().filter_map(|entry| match entry.health {
            crate::PluginHealth::Crashed => Some((entry.instance_id, "plugin_crashed")),
            crate::PluginHealth::Unavailable => Some((entry.instance_id, "plugin_unavailable")),
            _ => None,
        }))
        .collect();
    failed.sort_by_key(|(instance, _)| instance.as_uuid());
    failed.dedup_by_key(|(instance, _)| *instance);
    failed
        .into_iter()
        .filter_map(|(instance, reason)| {
            let (track, effect) = project.tracks().iter().find_map(|track| {
                track
                    .chain()
                    .iter()
                    .find(|effect| effect.id() == instance)
                    .map(|effect| (track, effect))
            })?;
            (effect.enabled()
                && crate::graph::track_reaches_output_target(project, track, master_sum_target))
            .then(|| UnavailableExportPlugin {
                track: track.name().to_owned(),
                instance,
                plugin_id: effect.plugin_id().id.clone(),
                reason,
            })
        })
        .collect()
}

/// v3 §6.2 immutable state returned to read-only Tool API queries.
#[derive(Clone, Debug, PartialEq)]
pub struct EngineSnapshot {
    instrument_conflicts: Vec<TrackId>,
    graph_generation: u64,
    project: Project,
    revision: ProjectRevision,
    history: Arc<Vec<HistoryEntry>>,
    history_cursor: usize,
    plugin_health: Vec<PluginHealthSnapshot>,
    plugin_parameters: Arc<crate::PluginParameterMap>,
}

/// Result of checking one plug-in instance against the committed project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PluginInstanceRevision {
    /// Runtime graph generation, including retries with no project edit.
    pub graph_generation: u64,
    /// Revision paired with the existence result.
    pub revision: ProjectRevision,
    /// Whether the instance remains in a committed effect chain.
    pub exists: bool,
}

/// Opaque, Service-issued fence for one native-editor parameter gesture.
///
/// The processor handle prevents an editor gesture from being committed to a
/// replacement processor that reused the same project instance ID.
#[derive(Clone)]
pub struct PluginEditorGestureFence {
    instance: InstanceId,
    plugin_id: float_core::PluginId,
    parameter: String,
    parameter_epoch: u64,
    preset_epoch: u64,
    processor: crate::NativePluginEditor,
}

impl PluginEditorGestureFence {
    /// Target processor instance for this fence.
    pub const fn instance(&self) -> InstanceId {
        self.instance
    }

    /// Returns whether two opaque fences describe the same target parameter epoch.
    ///
    /// This compares the instance, parameter, plug-in identity, parameter and
    /// explicit-preset epochs, and current processor identity. It deliberately
    /// ignores global project revisions and parameter values: unrelated project
    /// edits should not invalidate a target fence, while A→B→A still changes its
    /// parameter epoch.
    pub fn same_target_epoch(&self, other: &Self) -> bool {
        self.instance == other.instance
            && self.plugin_id == other.plugin_id
            && self.parameter == other.parameter
            && self.parameter_epoch == other.parameter_epoch
            && self.preset_epoch == other.preset_epoch
            && self.processor.same_processor(&other.processor)
    }
}

fn has_unsettled_editor_gesture(states: impl IntoIterator<Item = bool>) -> bool {
    states.into_iter().any(std::convert::identity)
}

/// One atomic read of editor state and the fence used to commit its gesture.
#[derive(Clone)]
pub struct PluginEditorGestureContext {
    /// Immutable project and parameter metadata snapshot paired with the fence.
    pub snapshot: EngineSnapshot,
    /// Opaque token accepted only while its target parameter/preset/processor remain current.
    pub fence: PluginEditorGestureFence,
}

#[derive(Default)]
struct PluginEditorEpochs {
    parameters: std::collections::HashMap<(InstanceId, String), u64>,
    presets: std::collections::HashMap<InstanceId, u64>,
}

impl PluginEditorEpochs {
    fn parameter(&self, instance: InstanceId, parameter: &str) -> u64 {
        self.parameters
            .get(&(instance, parameter.to_owned()))
            .copied()
            .unwrap_or_default()
    }

    fn preset(&self, instance: InstanceId) -> u64 {
        self.presets.get(&instance).copied().unwrap_or_default()
    }

    fn advance_commands(&mut self, commands: &[Command]) {
        for command in commands {
            match command {
                Command::SetEffectParam(edit) => {
                    let epoch = self
                        .parameters
                        .entry((edit.instance, edit.param_id.clone()))
                        .or_default();
                    *epoch = epoch.saturating_add(1);
                }
                Command::LoadPluginPreset(edit) => {
                    let epoch = self.presets.entry(edit.instance).or_default();
                    *epoch = epoch.saturating_add(1);
                }
                _ => {}
            }
        }
    }
}

fn plugin_editor_fence_matches(
    fence: &PluginEditorGestureFence,
    epochs: &PluginEditorEpochs,
    current_processor: Option<&crate::NativePluginEditor>,
) -> bool {
    epochs.parameter(fence.instance, &fence.parameter) == fence.parameter_epoch
        && epochs.preset(fence.instance) == fence.preset_epoch
        && current_processor.is_some_and(|current| fence.processor.same_processor(current))
}

/// Atomic Service-thread read of the committed project and the currently published
/// live graph's negotiated plug-in bus descriptors.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginBusLayoutSnapshot {
    tracks: Vec<PluginBusTrackProjection>,
    revision: ProjectRevision,
    descriptors: std::collections::HashMap<InstanceId, crate::PluginBusDescriptor>,
}

/// Small Service-side projection of one project track for bus metadata joins.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginBusTrackProjection {
    /// Stable track identifier.
    pub track_id: TrackId,
    /// Ordered plug-in instances in this track's chain.
    pub effects: Vec<PluginBusEffectProjection>,
}

/// Small Service-side projection of one persisted plug-in chain slot.
#[derive(Clone, Debug, PartialEq)]
pub struct PluginBusEffectProjection {
    /// Stable plug-in instance identifier.
    pub instance_id: InstanceId,
    /// Backend and provider identifier used for a friendly UI label.
    pub plugin_id: float_core::PluginId,
}

impl PluginBusLayoutSnapshot {
    /// Returns the projected track chains that own the plug-in instances.
    pub fn tracks(&self) -> &[PluginBusTrackProjection] {
        &self.tracks
    }

    /// Returns the revision paired with the project and live descriptors.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns descriptors captured from the live published graph.
    pub const fn descriptors(
        &self,
    ) -> &std::collections::HashMap<InstanceId, crate::PluginBusDescriptor> {
        &self.descriptors
    }

    /// Builds a layout snapshot from small project and live-graph projections.
    pub fn from_parts(
        tracks: Vec<PluginBusTrackProjection>,
        revision: ProjectRevision,
        descriptors: std::collections::HashMap<InstanceId, crate::PluginBusDescriptor>,
    ) -> Self {
        Self {
            tracks,
            revision,
            descriptors,
        }
    }
}

impl EngineSnapshot {
    /// Legacy instrument conflicts retained for load warnings and repair.
    pub fn instrument_conflicts(&self) -> &[TrackId] {
        &self.instrument_conflicts
    }
    /// Generation of the live graph paired with this snapshot.
    pub const fn graph_generation(&self) -> u64 {
        self.graph_generation
    }

    /// Returns the current immutable project snapshot.
    pub const fn project(&self) -> &Project {
        &self.project
    }

    /// Returns the current committed project revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.revision
    }

    /// Returns committed history entries in oldest-first order.
    pub fn history(&self) -> &[HistoryEntry] {
        &self.history[..self.history_cursor]
    }

    /// Returns the retained redo tail in replay order, starting at the current cursor.
    pub fn redo_history(&self) -> &[HistoryEntry] {
        &self.history[self.history_cursor..]
    }

    /// Returns whether one applied history entry can be undone.
    pub const fn can_undo(&self) -> bool {
        self.history_cursor > 0
    }

    /// Returns whether one retained history entry can be redone.
    pub fn can_redo(&self) -> bool {
        self.history_cursor < self.history.len()
    }

    /// Returns current runtime plug-in health keyed by effect instance.
    pub fn plugin_health(&self) -> &[PluginHealthSnapshot] {
        &self.plugin_health
    }

    /// Returns dynamic plugin parameters keyed by instance.
    pub fn plugin_parameters(&self) -> &crate::PluginParameterMap {
        &self.plugin_parameters
    }
}

/// v3 §2 control/Service-side owner of project state and graph publication.
///
/// The type is intended to live on the Audio Service thread. The CPAL callback owns
/// only the detached `RtProcessor`.
pub struct EngineService {
    bus: CommandBus,
    compiler: GraphCompiler,
    strict_supported_profile: bool,
    media: PlaybackMedia,
    peaks: std::collections::HashMap<MediaId, float_media::PeakPyramid>,
    runtime: PlaybackRuntime,
    next_generation: u64,
    history_log_dir: Option<PathBuf>,
    history_writer: Option<float_persist::HistoryLogWriter>,
    revision_subscribers: Vec<mpsc::Sender<ProjectRevision>>,
    callback_timing: crate::CallbackTimingSummary,
    export_active: Arc<AtomicBool>,
    export_cancel: Arc<AtomicBool>,
    export_manifest_dir: Option<PathBuf>,
    offline_graph: Arc<Mutex<Option<OfflineGraphCache>>>,
    bulk_analysis_active: Arc<AtomicBool>,
    /// Only populated while an async capture is pending; monotonically records
    /// touched instances, including A→B→A, without penalizing arrangement edits.
    capture_touched_instances: Option<std::collections::HashSet<InstanceId>>,
    capture_outcome_sequence: u64,
    plugin_editor_epochs: PluginEditorEpochs,
    #[cfg(test)]
    capture_job_override: Option<crate::plugin_capture::CaptureJob>,
    #[cfg(test)]
    capture_test_next: Option<Arc<crate::plugin_capture::TestCaptureJob>>,
    #[cfg(test)]
    capture_test_current: Option<Arc<crate::plugin_capture::TestCaptureJob>>,
}

use crate::offline_batch;

/// Immutable offline compiler/media inputs captured at one Service boundary.
/// Each call creates independent mutable DSP and foreign plug-in child state.
pub struct OfflineSnapshotRenderer {
    compiler: GraphCompiler,
    media: PlaybackMedia,
    generation: u64,
    batch_active: Arc<AtomicBool>,
    preroll_start: u64,
    cancelled: Option<Arc<AtomicBool>>,
}

impl Drop for OfflineSnapshotRenderer {
    fn drop(&mut self) {
        self.batch_active.store(false, Ordering::Release);
    }
}

impl OfflineSnapshotRenderer {
    /// Starts this detached render's DSP history at the supplied sample instead
    /// of at the song origin. Intended for bounded, approximate visualization.
    pub fn with_preroll_start(mut self, preroll_start: u64) -> Self {
        self.preroll_start = preroll_start;
        self
    }

    /// Cooperatively stop this detached snapshot's renders when the owner sets the flag.
    pub fn with_cancellation(mut self, cancelled: Arc<AtomicBool>) -> Self {
        self.compiler
            .set_offline_cancellation(Arc::clone(&cancelled));
        self.cancelled = Some(cancelled);
        self
    }

    /// Renders a caller-isolated project using the captured media and compiler.
    pub fn render_project_target(
        &self,
        project: &Project,
        start_sample: u64,
        end_sample: u64,
        master_sum_target: Option<TrackId>,
    ) -> Result<OfflineRender, EngineServiceError> {
        render_project_snapshot_with_preroll(
            &Mutex::new(None),
            &self.compiler,
            project,
            &self.media,
            self.generation,
            (self.preroll_start, start_sample, end_sample),
            OfflineGraphRenderContext {
                export: false,
                cancelled: self.cancelled.as_deref().unwrap_or(&AtomicBool::new(false)),
                master_sum_target,
            },
        )
    }
}

struct OfflineGraphCache {
    project: Project,
    media_signature: Vec<(MediaId, usize, usize, u32, u16)>,
    max_block_frames: usize,
    graph: CompiledGraph,
    prepared: Vec<Arc<float_plugin_sandbox::SandboxGainChain>>,
}

// A bounded settling opportunity, not a vendor load-complete signal. No VST3/AU
// common API proves sample readiness. Warn even after this budget has elapsed.
const OFFLINE_WARMUP: Duration = Duration::from_secs(5);
// After the warmup floor, keep settling while a child still reads files or
// burns CPU (a sample or wavetable loader), until it stays quiet this long.
// Kontakt 8 read samples for ~13 s after a state restore, well past the floor.
const OFFLINE_SETTLE_QUIET: Duration = Duration::from_millis(1500);
const OFFLINE_SETTLE_SAMPLE: Duration = Duration::from_millis(250);
// Bound for a loader that never goes quiet (for example one streaming forever).
const OFFLINE_SETTLE_CEILING: Duration = Duration::from_secs(120);
// One rebuild normally adopts the settled latency. Allow two more if a child
// publishes again during compilation. This bounds graph construction, not a
// settling period: we neither wait for another report nor rewarm retained children.
const MAX_OFFLINE_LATENCY_REPLANS: usize = 3;
// Export and snapshot renderers issue exact 128-frame graph calls regardless of
// the maximum block capacity negotiated with a sandboxed plug-in.
const OFFLINE_RENDER_BLOCK_FRAMES: usize = 128;

fn process_warmup_blocks(
    settled: bool,
    sample_rate: u32,
    frames: usize,
    cancelled: &AtomicBool,
    release_remaining: &mut Duration,
    outputs: &mut [float_plugin_sandbox::SandboxBusBuffer],
    mut process: impl FnMut(
        bool,
        &mut [float_plugin_sandbox::SandboxBusBuffer],
    ) -> Result<(), EngineServiceError>,
) -> Result<(), EngineServiceError> {
    let fade_blocks = (sample_rate as usize).div_ceil(10 * frames);
    // The previous output can still contain a release after load settling.
    // Drain it before CC120, which can itself change the next attack.
    let silent = |buses: &[float_plugin_sandbox::SandboxBusBuffer]| {
        buses.iter().all(|bus| {
            bus.left()
                .iter()
                .take(frames)
                .chain(bus.right().iter().take(frames))
                .all(|v| f32::from_bits(v.load(Ordering::Relaxed)).abs() < 1e-8)
        })
    };
    if settled && !silent(outputs) {
        let available = *release_remaining;
        let start = Instant::now();
        let mut quiet = 0;
        for _ in 0..(u64::from(sample_rate) * 40).div_ceil(frames as u64) {
            if cancelled.load(Ordering::Acquire) {
                return Err(EngineServiceError::ExportCancelled);
            }
            if start.elapsed() >= available.min(Duration::from_secs(2)) {
                break;
            }
            if let Err(error) = process(false, outputs) {
                *release_remaining = available.saturating_sub(start.elapsed());
                return Err(error);
            }
            quiet = if silent(outputs) { quiet + 1 } else { 0 };
            if quiet >= fade_blocks {
                break;
            }
        }
        *release_remaining = available.saturating_sub(start.elapsed());
    }
    // After CC120, allow 100 ms of audio for short fades (Vital AU with delay/reverb).
    let extra = if settled { fade_blocks } else { 0 };
    for block in 0..=extra {
        if cancelled.load(Ordering::Acquire) {
            return Err(EngineServiceError::ExportCancelled);
        }
        process(settled && block == 0, outputs)?;
    }
    Ok(())
}

fn prepare_offline_processors(
    graph: &CompiledGraph,
    prepared: &mut Vec<Arc<float_plugin_sandbox::SandboxGainChain>>,
    sample_rate: u32,
    budget: Duration,
    cancelled: &AtomicBool,
    master_sum_target: Option<usize>,
    release_remaining: &mut Duration,
) -> Result<Vec<InstanceId>, EngineServiceError> {
    use float_plugin_sandbox::SandboxBusBuffer;
    let processors = graph.offline_processors(master_sum_target);
    prepared.retain(|previous| {
        processors
            .iter()
            .any(|(_, chain)| Arc::ptr_eq(previous, chain))
    });
    let pending = processors
        .iter()
        .filter(|(_, chain)| !prepared.iter().any(|previous| Arc::ptr_eq(previous, chain)))
        .collect::<Vec<_>>();
    // Settle using the graph's render block size. The sandbox can be prepared
    // for larger blocks than the graph sends; leaving `last_block_frames` at
    // that larger warmup size would push excess silence into the graph's
    // block-sized latency FIFO on the first render call.
    let frames = pending
        .iter()
        .map(|(_, chain)| chain.block_frames())
        .min()
        .unwrap_or(OFFLINE_RENDER_BLOCK_FRAMES)
        .min(OFFLINE_RENDER_BLOCK_FRAMES);
    let mut buffers = pending
        .iter()
        .map(|(_, chain)| {
            let frames = chain.block_frames();
            let inputs = chain
                .input_bus_descriptors()
                .iter()
                .filter(|bus| bus.active)
                .map(|bus| SandboxBusBuffer::new(bus.index, bus.channels, frames))
                .collect::<Vec<_>>();
            let outputs = chain
                .output_bus_descriptors()
                .iter()
                .filter(|bus| bus.active)
                .map(|bus| SandboxBusBuffer::new(bus.index, bus.channels, frames))
                .collect::<Vec<_>>();
            (inputs, outputs)
        })
        .collect::<Vec<_>>();
    let mut abandoned = vec![false; pending.len()];
    let started = Instant::now();
    let mut next_block = started;
    // Children whose file-read and CPU counters are readable extend the
    // settling phase while they load; others wait for the budget alone.
    let counters = pending
        .iter()
        .any(|(_, chain)| chain.process_activity().is_some());
    let mut settle = float_plugin_sandbox::process_activity::LoadSettle::new(
        pending.len(),
        budget,
        OFFLINE_SETTLE_QUIET,
        budget.max(OFFLINE_SETTLE_CEILING),
    );
    let mut next_sample = started;
    let mut settled = pending.is_empty();
    while !settled {
        if counters {
            if Instant::now() >= next_sample {
                let samples = pending
                    .iter()
                    .map(|(_, chain)| chain.process_activity())
                    .collect::<Vec<_>>();
                settled = settle.observe(started.elapsed(), &samples)
                    != float_plugin_sandbox::process_activity::SettleState::Waiting;
                next_sample = Instant::now() + OFFLINE_SETTLE_SAMPLE;
            }
        } else {
            settled = started.elapsed() >= budget;
        }
        if cancelled.load(Ordering::Acquire) {
            return Err(EngineServiceError::ExportCancelled);
        }
        for (((instance, chain), (inputs, outputs)), abandoned) in
            pending.iter().zip(&mut buffers).zip(&mut abandoned)
        {
            if cancelled.load(Ordering::Acquire) {
                return Err(EngineServiceError::ExportCancelled);
            }
            // Only MIDI receivers need the final discarded blocks. Send CC120
            // after the release has had the full warmup to decay, before rebase.
            if *abandoned || (settled && !chain.accepts_midi()) {
                continue;
            }
            // Music keeps a bypassed instance running with its wet output
            // discarded; Legacy never runs it. Its failure therefore must not
            // stop a render Legacy completes: stop warming it instead.
            let discarded = graph.processor_output_discarded(*instance);
            if chain.health() != float_plugin_sandbox::PluginHealth::Available {
                if discarded {
                    *abandoned = true;
                    continue;
                }
                return Err(EngineServiceError::OfflinePluginNotReady(*instance));
            }
            // Only silent buses; no project MIDI/automation, note chasing or
            // timeline advance. Child main threads keep pumping independently.
            let result = process_warmup_blocks(
                settled,
                sample_rate,
                frames,
                cancelled,
                release_remaining,
                outputs,
                |cut, outputs| {
                    if (cut && chain.queue_offline_all_sound_off().is_err())
                        || chain
                            .process_bus_buffers_offline_block_checked(frames, inputs, outputs)
                            .is_err()
                    {
                        return Err(EngineServiceError::OfflinePluginProcessingFailed(*instance));
                    }
                    Ok(())
                },
            );
            if let Err(error) = result {
                if cancelled.load(Ordering::Acquire) {
                    return Err(EngineServiceError::ExportCancelled);
                }
                if discarded {
                    *abandoned = true;
                    continue;
                }
                return Err(error);
            }
        }
        if settled {
            break;
        }
        next_block += Duration::from_secs_f64(frames as f64 / f64::from(sample_rate));
        // Never catch up in a burst after a slow vendor call.
        next_block = next_block.max(Instant::now());
        while Instant::now() < next_block {
            if cancelled.load(Ordering::Acquire) {
                return Err(EngineServiceError::ExportCancelled);
            }
            thread::sleep(
                next_block
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(10)),
            );
        }
    }
    if cancelled.load(Ordering::Acquire) {
        return Err(EngineServiceError::ExportCancelled);
    }
    // Warmup is deliberately outside the requested render timeline. Drain its
    // final child output and rebase only host-side sequence/alignment state;
    // resetting the plug-in here could restart an asynchronous sample load.
    for (instance, chain) in &processors {
        if cancelled.load(Ordering::Acquire) {
            return Err(EngineServiceError::ExportCancelled);
        }
        if chain.rebase_offline_render_after_warmup().is_err()
            && !graph.processor_output_discarded(*instance)
        {
            if cancelled.load(Ordering::Acquire) {
                return Err(EngineServiceError::ExportCancelled);
            }
            return Err(EngineServiceError::OfflinePluginNotReady(*instance));
        }
    }
    // Retain actual Arcs, not pointer addresses which could be recycled. State/
    // parameter changes creating a new child require a fresh settling phase.
    *prepared = processors
        .iter()
        .map(|(_, chain)| Arc::clone(chain))
        .collect();
    Ok(processors.iter().map(|(instance, _)| *instance).collect())
}

fn offline_graph_error(error: GraphCompileError) -> EngineServiceError {
    match error {
        GraphCompileError::OfflineCancelled => EngineServiceError::ExportCancelled,
        other => other.into(),
    }
}

fn reset_and_prepare_offline_processors(
    graph: &CompiledGraph,
    prepared: &mut Vec<Arc<float_plugin_sandbox::SandboxGainChain>>,
    sample_rate: u32,
    budget: Duration,
    cancelled: &AtomicBool,
    master_sum_target: Option<usize>,
    release_remaining: &mut Duration,
) -> Result<Vec<InstanceId>, EngineServiceError> {
    if cancelled.load(Ordering::Acquire) {
        return Err(EngineServiceError::ExportCancelled);
    }
    graph
        .reset_for_offline_render(master_sum_target)
        .map_err(offline_graph_error)?;
    graph.drain_offline_native_restores();
    // A processor reset may deactivate/reactivate the plug-in and restart an
    // asynchronous sample load. Cached Arcs still identify the same child, but
    // they no longer prove that its post-reset resources have settled.
    prepared.clear();
    prepare_offline_processors(
        graph,
        prepared,
        sample_rate,
        budget,
        cancelled,
        master_sum_target,
        release_remaining,
    )
}

fn playback_media_signature(media: &PlaybackMedia) -> Vec<(MediaId, usize, usize, u32, u16)> {
    let mut signature = media
        .iter()
        .map(|(id, buffer)| {
            (
                *id,
                buffer.samples().as_ptr() as usize,
                buffer.samples().len(),
                buffer.sample_rate(),
                buffer.channels(),
            )
        })
        .collect::<Vec<_>>();
    signature.sort_by_key(|entry| entry.0.as_uuid());
    signature
}

#[cfg(test)]
fn with_offline_graph<T>(
    cache: &Mutex<Option<OfflineGraphCache>>,
    compiler: &GraphCompiler,
    project: &Project,
    media: &PlaybackMedia,
    generation: u64,
    render: impl FnOnce(&mut CompiledGraph) -> Result<T, EngineServiceError>,
) -> Result<T, EngineServiceError> {
    with_offline_graph_cancellable(
        cache,
        compiler,
        project,
        media,
        (generation, 0..i64::MAX),
        OfflineGraphRenderContext {
            export: false,
            cancelled: &AtomicBool::new(false),
            master_sum_target: None,
        },
        render,
    )
}

struct OfflineGraphRenderContext<'a> {
    export: bool,
    cancelled: &'a AtomicBool,
    master_sum_target: Option<TrackId>,
}

fn export_clap_instances(compiler: &GraphCompiler, project: &Project) -> Vec<InstanceId> {
    if compiler.external_clap.is_none() {
        return Vec::new();
    }
    project
        .tracks()
        .iter()
        .flat_map(|t| t.chain())
        .filter(|e| {
            e.plugin_id().backend == PluginBackendKind::Clap
                && !crate::graph::is_retained_self_clap(e.plugin_id())
        })
        .map(|e| e.id())
        .collect()
}

fn native_lanes(
    project: &Project,
) -> impl Iterator<Item = ((InstanceId, u32), &float_core::AutomationLane, &str)> {
    use PluginBackendKind::{Au, Vst3};
    project
        .tracks()
        .iter()
        .flat_map(|t| t.automation())
        .filter_map(|lane| match lane.target() {
            AutomationTarget::Plugin {
                instance_id,
                plugin_id,
                param_id,
                ..
            } if matches!(plugin_id.backend, Au | Vst3)
                && lane.state() == &AutomationLaneState::Active
                && !lane.points().is_empty() =>
            {
                let k = crate::graph::sandbox_parameter_id(param_id)?;
                Some(((*instance_id, k), lane, param_id.as_str()))
            }
            _ => None,
        })
}

fn lane_event(parameter_id: u32, value: f64) -> float_plugin_sandbox::SandboxParameterEvent {
    float_plugin_sandbox::SandboxParameterEvent {
        sample_offset: 0,
        parameter_id,
        value,
    }
}
fn plan_native_releases(
    before: &Project,
    skipped: impl Fn(&float_core::AutomationLane) -> bool,
    after: &Project,
    lookup: impl Fn(InstanceId) -> Option<Arc<float_plugin_sandbox::SandboxGainChain>>,
) -> ClapLaneRebuilds {
    let mut plan = ClapLaneRebuilds::default();
    let old: HashSet<_> = native_lanes(before)
        .filter(|t| !skipped(t.1))
        .map(|t| t.0)
        .collect();
    let new: HashSet<_> = native_lanes(after).map(|t| t.0).collect();
    for id in old
        .symmetric_difference(&new)
        .map(|p| p.0)
        .collect::<HashSet<_>>()
    {
        let (Some(a), Some(b), Some(chain)) = (
            clap_edit_effect(before, id),
            clap_edit_effect(after, id),
            lookup(id),
        ) else {
            continue;
        };
        if a.plugin_id() != b.plugin_id()
            || a.stable_slot_id() != b.stable_slot_id()
            || chain.is_clap_child()
        {
            continue;
        }
        let key = |name: &str| crate::graph::sandbox_parameter_id(name).map(|k| (id, k));
        // Capture can remove an unreadable key on either side of a lane change.
        if a.params().keys().chain(b.params().keys()).any(|k| {
            a.params().contains_key(k) != b.params().contains_key(k)
                && !key(k).is_some_and(|p| old.contains(&p) != new.contains(&p))
        }) {
            continue;
        }
        let mut events = Vec::new();
        for (name, &value) in b.params() {
            if let Some(p) = key(name)
                && ((old.contains(&p) && !new.contains(&p)) || a.params().get(name) != Some(&value))
            {
                events.push(lane_event(p.1, value));
            }
        }
        plan.native.insert(id, (chain, events));
    }
    plan
}

fn with_offline_graph_cancellable<T>(
    cache: &Mutex<Option<OfflineGraphCache>>,
    compiler: &GraphCompiler,
    project: &Project,
    media: &PlaybackMedia,
    (generation, range): (u64, std::ops::Range<i64>),
    context: OfflineGraphRenderContext<'_>,
    render: impl FnOnce(&mut CompiledGraph) -> Result<T, EngineServiceError>,
) -> Result<T, EngineServiceError> {
    let OfflineGraphRenderContext {
        cancelled,
        master_sum_target,
        ..
    } = context;
    // The offline graph owns a separate foreign-plugin pool. VST3 instances in
    // that pool are configured for kOffline during child startup; the live
    // compiler and its realtime children keep their existing process mode.
    let compiler = compiler.clone().with_offline_rendering();
    let compile_error = |error| {
        // Detached preview callers distinguish interrupted clip precompilation
        // from an export cancellation. Keep their existing graph error contract.
        if context.export {
            offline_graph_error(error)
        } else {
            EngineServiceError::Graph(error)
        }
    };
    let mut cache = cache
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let media_signature = playback_media_signature(media);
    let clap = export_clap_instances(&compiler, project);
    let matches = clap.is_empty()
        && cache.as_ref().is_some_and(|entry| {
            entry.project == *project
                && entry.media_signature == media_signature
                && entry.max_block_frames == compiler.max_block_frames()
        });
    if !matches {
        // This pool belongs only to the offline graph, never the playing graph.
        // Adopt unchanged VST3/AU children across edits/stems. Build mutable
        // built-ins and external CLAP afresh for each render.
        let graph = if let Some(previous) = cache
            .as_ref()
            .filter(|entry| entry.max_block_frames == compiler.max_block_frames())
        {
            let plan = plan_native_releases(
                &previous.project,
                |lane| previous.graph.skipped_lanes.contains(lane),
                project,
                |id| {
                    previous
                        .graph
                        .native_plugin_editor(id)
                        .map(|editor| editor.chain)
                },
            );
            let pool = previous
                .graph
                .builtin_processor_pool(&previous.project)
                .without_builtins()
                .without_external_clap()
                .with_lane_edits(plan.native.keys().copied());
            let graph = compiler
                .compile_reusing(project, media, generation, &pool)
                .map_err(compile_error)?;
            plan.check_chains(project, &graph)?;
            plan.deliver_native(&graph);
            graph
        } else {
            compiler
                .compile(project, media, generation)
                .map_err(compile_error)?
        };
        let prepared = cache
            .as_mut()
            .map(|entry| std::mem::take(&mut entry.prepared))
            .unwrap_or_default();
        *cache = Some(OfflineGraphCache {
            project: project.clone(),
            media_signature,
            max_block_frames: compiler.max_block_frames(),
            graph,
            prepared,
        });
    }
    let entry = cache.as_mut().expect("offline graph was populated");
    // Keep the native cache, but never carry a CLAP voice, lane value or
    // vendor state across requests. Scope the cleanup over all error paths.
    struct RenderLease<'a> {
        cache: &'a mut OfflineGraphCache,
        close_clap: bool,
    }
    impl Drop for RenderLease<'_> {
        fn drop(&mut self) {
            if self.close_clap {
                self.cache.graph.close_offline_clap();
            }
            self.cache.prepared.retain(|chain| {
                !(chain.retired_after_offline_cancel()
                    || (self.close_clap && chain.is_clap_child()))
            });
        }
    }
    let lease = RenderLease {
        cache: entry,
        close_clap: !clap.is_empty(),
    };
    let entry = &mut *lease.cache;
    let check_clap =
        |graph: &CompiledGraph, before_render: bool| -> Result<(), EngineServiceError> {
            if clap.is_empty() {
                return Ok(());
            }
            let health = graph.plugin_health();
            for track in project.tracks().iter().filter(|track| {
                crate::graph::track_reaches_output_target(project, track, master_sum_target)
            }) {
                for effect in track
                    .chain()
                    .iter()
                    .filter(|e| e.enabled() && clap.contains(&e.id()))
                {
                    let status = health.iter().find(|h| h.instance_id == effect.id());
                    // Keep compile warnings for preview fidelity. Export must report
                    // the affected tracks before staging can retry a failed load.
                    if let Some(h) = status {
                        if before_render
                            && context.export
                            && matches!(
                                h.health,
                                crate::PluginHealth::Unavailable | crate::PluginHealth::Crashed
                            )
                        {
                            return Err(EngineServiceError::ExportPluginsUnavailable(
                                unavailable_export_plugins(graph, project, master_sum_target),
                            ));
                        }
                        if h.health == crate::PluginHealth::Unavailable
                            || (h.health == crate::PluginHealth::Available
                                && h.reason
                                    .as_deref()
                                    .is_none_or(|r| r == "plugin_automation_skipped"))
                        {
                            continue;
                        }
                    }
                    return Err(EngineServiceError::OfflinePluginProcessingFailed(
                        effect.id(),
                    ));
                }
            }
            Ok(())
        };
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if cancelled.load(Ordering::Acquire) {
            return Err(EngineServiceError::ExportCancelled);
        }
        let health = entry.graph.plugin_health();
        let Some(pending) = health
            .iter()
            .filter(|health| {
                project.tracks().iter().any(|track| {
                    track
                        .chain()
                        .iter()
                        .any(|effect| effect.id() == health.instance_id)
                        && crate::graph::track_reaches_output_target(
                            project,
                            track,
                            master_sum_target,
                        )
                })
            })
            .find(|health| health.health == float_plugin_sandbox::PluginHealth::BypassedUnhealthy)
        else {
            break;
        };
        if Instant::now() >= deadline {
            return Err(EngineServiceError::OfflinePluginNotReady(
                pending.instance_id,
            ));
        }
        thread::sleep(Duration::from_millis(50));
    }
    check_clap(&entry.graph, true)?;
    // A cache hit still has the previous render's staging FIFOs. A cache miss
    // already built fresh staging and must not retry a failed instantiation.
    if matches {
        let pool = entry.graph.builtin_processor_pool(project);
        let next_graph = compiler
            .compile_reusing(project, media, generation, &pool)
            .map_err(compile_error)?;
        drop(pool);
        entry.graph = next_graph;
    }
    let target_index = master_sum_target
        .map(|track_id| {
            entry
                .graph
                .output_index_for_track(track_id)
                .ok_or(EngineServiceError::OfflineRenderTargetMissing(track_id))
        })
        .transpose()?;
    if let Some(pool) = entry.graph.program_pool(project, target_index, range) {
        entry.graph = compiler
            .compile_reusing(project, media, generation, &pool)
            .map_err(compile_error)?;
    }
    let mut release_remaining = Duration::from_secs(5);
    let instances = reset_and_prepare_offline_processors(
        &entry.graph,
        &mut entry.prepared,
        project.meta().sample_rate(),
        OFFLINE_WARMUP,
        cancelled,
        target_index,
        &mut release_remaining,
    )?;
    // The first blocks deliver the project's parameter values, and a limiter's
    // look-ahead switch then changes the latency this graph was built with.
    // Rebuild around the same children; they stay prepared, so nothing settles twice.
    let mut replans = 0;
    while let Some(changed) = entry.graph.offline_latency_change(target_index) {
        if replans == MAX_OFFLINE_LATENCY_REPLANS {
            return Err(EngineServiceError::OfflinePluginLatencyChanged(changed));
        }
        replans += 1;
        let pool = entry
            .graph
            .builtin_processor_pool(project)
            .with_offline_start_failures(&entry.graph);
        let next_graph = compiler
            .compile_reusing(project, media, generation, &pool)
            .map_err(compile_error)?;
        drop(pool);
        entry.graph = next_graph;
        prepare_offline_processors(
            &entry.graph,
            &mut entry.prepared,
            project.meta().sample_rate(),
            OFFLINE_WARMUP,
            cancelled,
            target_index,
            &mut release_remaining,
        )?;
    }
    entry
        .graph
        .finish_offline_render_warnings(&instances, context.export);
    check_clap(&entry.graph, true)?;
    let output = render(&mut entry.graph);
    // Cancellation can interrupt a sandbox wait inside a block.
    if cancelled.load(Ordering::Acquire) {
        return Err(EngineServiceError::ExportCancelled);
    }
    let output = output?;
    check_clap(&entry.graph, false)?;
    Ok(output)
}

fn stem_render_project(project: &Project, track: &float_core::Track) -> (Project, Option<TrackId>) {
    let mut isolated = project.clone();
    let is_bus = track.kind() == float_core::TrackKind::Bus;
    for candidate in isolated.tracks_mut() {
        // Bus selects its full upstream return at the master input. Source
        // stems retain established solo + sends + master-FX behavior.
        candidate.set_solo(!is_bus && candidate.id() == track.id());
    }
    (isolated, is_bus.then_some(track.id()))
}

/// Solo判定のテストが書き出しと同じステム用プロジェクトを得るための窓口。
#[cfg(test)]
pub(crate) fn stem_render_project_for_tests(
    project: &Project,
    track: &float_core::Track,
) -> (Project, Option<TrackId>) {
    stem_render_project(project, track)
}

#[cfg(test)]
#[path = "offline_batch_service_tests.rs"]
mod offline_batch_service_tests;

enum OfflineRenderResponse {
    Render(mpsc::SyncSender<Result<OfflineRender, EngineServiceError>>),
    Draft(
        mpsc::SyncSender<Result<(Draft, OfflineRender), EngineServiceError>>,
        Draft,
    ),
}

struct OfflineRenderJob {
    project: Project,
    media: PlaybackMedia,
    compiler: GraphCompiler,
    offline_graph: Arc<Mutex<Option<OfflineGraphCache>>>,
    generation: u64,
    start_sample: u64,
    end_sample: u64,
    master_sum_target: Option<TrackId>,
    started: Option<mpsc::SyncSender<()>>,
    response: OfflineRenderResponse,
}

impl OfflineRenderJob {
    fn send_error(self, error: EngineServiceError) {
        match self.response {
            OfflineRenderResponse::Render(response) => {
                let _ = response.send(Err(error));
            }
            OfflineRenderResponse::Draft(response, _) => {
                let _ = response.send(Err(error));
            }
        }
    }

    fn run(self) {
        if let Some(started) = &self.started {
            let _ = started.send(());
        }
        let render = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            render_project_snapshot(
                &self.offline_graph,
                &self.compiler,
                &self.project,
                &self.media,
                self.generation,
                self.start_sample,
                self.end_sample,
                self.master_sum_target,
            )
        }))
        .unwrap_or(Err(EngineServiceError::OfflineRenderWorkerUnavailable));
        match self.response {
            OfflineRenderResponse::Render(response) => {
                let _ = response.send(render);
            }
            OfflineRenderResponse::Draft(response, draft) => {
                let _ = response.send(render.map(|render| (draft, render)));
            }
        }
    }
}

fn offline_render_worker(requests: mpsc::Receiver<OfflineRenderJob>) {
    while let Ok(job) = requests.recv() {
        job.run();
    }
}

// This worker boundary keeps render inputs explicit; the optional output target
// is passed alongside the bounded interval without allocating a request wrapper.
#[allow(clippy::too_many_arguments)]
fn enqueue_offline_render(
    service: &EngineService,
    requests: &mpsc::SyncSender<OfflineRenderJob>,
    project: Project,
    start_sample: u64,
    end_sample: u64,
    master_sum_target: Option<TrackId>,
    started: Option<mpsc::SyncSender<()>>,
    response: OfflineRenderResponse,
) {
    let job = OfflineRenderJob {
        project,
        media: service.media.clone(),
        compiler: service.compiler.clone(),
        offline_graph: Arc::clone(&service.offline_graph),
        generation: service.next_generation,
        start_sample,
        end_sample,
        master_sum_target,
        started,
        response,
    };
    match requests.try_send(job) {
        Ok(()) => {}
        Err(mpsc::TrySendError::Full(job)) => {
            job.send_error(EngineServiceError::OfflineRenderBusy);
        }
        Err(mpsc::TrySendError::Disconnected(job)) => {
            job.send_error(EngineServiceError::OfflineRenderWorkerUnavailable);
        }
    }
}

// Mirrors the graph compiler inputs and the requested output selection.
#[allow(clippy::too_many_arguments)]
fn render_project_snapshot(
    offline_graph: &Mutex<Option<OfflineGraphCache>>,
    compiler: &GraphCompiler,
    project: &Project,
    media: &PlaybackMedia,
    generation: u64,
    start_sample: u64,
    end_sample: u64,
    master_sum_target: Option<TrackId>,
) -> Result<OfflineRender, EngineServiceError> {
    render_project_snapshot_with_preroll(
        offline_graph,
        compiler,
        project,
        media,
        generation,
        (0, start_sample, end_sample),
        OfflineGraphRenderContext {
            export: false,
            cancelled: &AtomicBool::new(false),
            master_sum_target,
        },
    )
}

fn render_project_snapshot_with_preroll(
    offline_graph: &Mutex<Option<OfflineGraphCache>>,
    compiler: &GraphCompiler,
    project: &Project,
    media: &PlaybackMedia,
    generation: u64,
    (preroll_start, start_sample, end_sample): (u64, u64, u64),
    context: OfflineGraphRenderContext<'_>,
) -> Result<OfflineRender, EngineServiceError> {
    let OfflineGraphRenderContext {
        cancelled,
        master_sum_target,
        ..
    } = context;
    if cancelled.load(Ordering::Acquire) {
        return Err(EngineServiceError::ExportCancelled);
    }
    let start = i64::try_from(start_sample).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let end = i64::try_from(end_sample).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let request = crate::recording::RenderRequest {
        start,
        end,
        preroll_start: i64::try_from(preroll_start)
            .map_err(|_| GraphCompileError::InvalidTimelineRange)?,
        latency_frames: 0,
        tail: crate::recording::TailPolicy::FixedFrames(0),
    };
    let plan = request.plan().map_err(EngineServiceError::RenderContract)?;
    let process_start =
        u64::try_from(plan.process_start).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let process_end =
        u64::try_from(plan.process_end).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let selected_start =
        u64::try_from(plan.requested_start).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let selected_end =
        u64::try_from(plan.requested_end).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let frame_count =
        usize::try_from(plan.output_frames).map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    let sample_count = frame_count
        .checked_mul(2)
        .ok_or(GraphCompileError::InvalidTimelineRange)?;
    let mut samples = Vec::new();
    samples
        .try_reserve_exact(sample_count)
        .map_err(|_| GraphCompileError::InvalidTimelineRange)?;
    samples.resize(sample_count, 0.0);
    with_offline_graph_cancellable(
        offline_graph,
        compiler,
        project,
        media,
        (generation, plan.process_start..i64::MAX),
        context,
        |graph| {
            let master_sum_target = master_sum_target
                .map(|track_id| {
                    graph
                        .output_index_for_track(track_id)
                        .ok_or(EngineServiceError::OfflineRenderTargetMissing(track_id))
                })
                .transpose()?;
            let warnings = graph.warnings().to_vec();
            graph.start_processing();
            let render_result: Result<(), EngineServiceError> = (|| {
                let mut block_start = process_start;
                let mut block_samples = vec![0.0; OFFLINE_RENDER_BLOCK_FRAMES * 2];
                while block_start < process_end {
                    if cancelled.load(Ordering::Acquire) {
                        return Err(EngineServiceError::ExportCancelled);
                    }
                    let block_frames =
                        (process_end - block_start).min(OFFLINE_RENDER_BLOCK_FRAMES as u64);
                    let block_sample_count = usize::try_from(block_frames)
                        .map_err(|_| GraphCompileError::InvalidTimelineRange)?
                        .checked_mul(2)
                        .ok_or(GraphCompileError::InvalidTimelineRange)?;
                    let block_end = block_start
                        .checked_add(block_frames)
                        .ok_or(GraphCompileError::InvalidTimelineRange)?;
                    graph
                        .render_offline_block_checked_with_target(
                            block_start,
                            &mut block_samples[..block_sample_count],
                            master_sum_target,
                        )
                        .map_err(EngineServiceError::from)?;
                    let copy_start = block_start.max(selected_start);
                    let copy_end = block_end.min(selected_end);
                    if copy_start < copy_end {
                        let source_start = usize::try_from(copy_start - block_start)
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?
                            .checked_mul(2)
                            .ok_or(GraphCompileError::InvalidTimelineRange)?;
                        let destination_start = usize::try_from(copy_start - selected_start)
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?
                            .checked_mul(2)
                            .ok_or(GraphCompileError::InvalidTimelineRange)?;
                        let copy_samples = usize::try_from(copy_end - copy_start)
                            .map_err(|_| GraphCompileError::InvalidTimelineRange)?
                            .checked_mul(2)
                            .ok_or(GraphCompileError::InvalidTimelineRange)?;
                        let destination_end = destination_start
                            .checked_add(copy_samples)
                            .ok_or(GraphCompileError::InvalidTimelineRange)?;
                        let source_end = source_start
                            .checked_add(copy_samples)
                            .ok_or(GraphCompileError::InvalidTimelineRange)?;
                        samples[destination_start..destination_end]
                            .copy_from_slice(&block_samples[source_start..source_end]);
                    }
                    block_start = block_end;
                }
                Ok(())
            })();
            graph.stop_processing();
            render_result?;
            Ok(OfflineRender {
                start_sample,
                sample_rate: project.meta().sample_rate(),
                samples,
                warnings,
            })
        },
    )
}

/// Opens the project's background history-log writer, degrading to `None` on failure.
///
/// A missing writer only costs audit lines; `project.json` stays the state of record,
/// so an unwritable log must never prevent the engine from starting.
fn open_history_writer(project_dir: &Path) -> Option<float_persist::HistoryLogWriter> {
    match float_persist::HistoryLogWriter::open(project_dir) {
        Ok(writer) => Some(writer),
        Err(error) => {
            eprintln!("float-engine: history.jsonl writer unavailable: {error}");
            None
        }
    }
}

/// Reject unresolved or disabled external CLAP before staging. The compiled
/// graph must additionally prove that each newly inserted child is ready.
fn refuse_unhosted_clap_insertion(
    compiler: &GraphCompiler,
    batch: &Batch,
) -> Result<(), EngineServiceError> {
    for command in &batch.commands {
        let ids: &[String] = match command {
            Command::InsertEffect(insert) => std::slice::from_ref(&insert.plugin_id),
            Command::ReplacePluginChain(replace) => &replace.plugin_ids,
            _ => continue,
        };
        for id in ids {
            if let Some(descriptor_id) = id.strip_prefix("clap:")
                && !crate::graph::clap_plugin_is_hosted(descriptor_id)
                && compiler
                    .external_clap
                    .as_ref()
                    .and_then(|catalog| catalog.resolve(descriptor_id))
                    .is_none()
            {
                return Err(EngineServiceError::ClapPluginNotHosted {
                    plugin_id: descriptor_id.to_owned(),
                });
            }
        }
    }
    Ok(())
}

impl EngineService {
    /// Read one live external CLAP Plain value on the control thread, not the READY default.
    pub fn external_clap_value(&self, instance: InstanceId, id: u32) -> Option<f64> {
        let editor = self.runtime.native_plugin_editor(instance)?;
        if !editor.chain.is_clap_child() {
            return None;
        }
        editor.chain.read_parameter(id).ok()
    }

    fn validate_external_edits(
        &self,
        project: &Project,
        graph: Option<&CompiledGraph>,
        commands: &[Command],
    ) -> Result<(), EngineServiceError> {
        for command in commands {
            if let Command::SetEffectParam(edit) = command
                && clap_edit_effect(project, edit.instance)
                    .is_some_and(|e| e.plugin_id().backend == PluginBackendKind::Au)
                && let Some(id) = crate::graph::sandbox_parameter_id(&edit.param_id)
                && let Some(editor) = graph
                    .and_then(|g| g.native_plugin_editor(edit.instance))
                    .or_else(|| self.runtime.native_plugin_editor(edit.instance))
                && !editor.chain.plugin_parameters().iter().any(|p| p.id == id)
            {
                return Err(GraphCompileError::UnsupportedProfile {
                    feature: "AU parameter",
                    reason: "parameter ID not published by the Audio Unit",
                }
                .into());
            }
        }
        // History restoration bypasses edit validation. Only unchanged saved lanes
        // may be skipped when a normal batch builds its candidate graph.
        if let Some(graph) = graph
            && graph.skipped_lanes.iter().any(|lane| {
                !self
                    .project()
                    .tracks()
                    .iter()
                    .any(|track| track.automation().contains(lane))
            })
        {
            return Err(GraphCompileError::UnsupportedProfile {
                feature: "Music parameter capability",
                reason: "exact native ID, realtime writable capability and actual value domain are required",
            }.into());
        }
        let Some(graph) = graph.filter(|_| self.compiler.external_clap.is_some()) else {
            return Ok(());
        };
        // Validate even overwritten writes. No live processor is touched by a draft.
        for command in commands {
            let Command::SetEffectParam(update) = command else {
                continue;
            };
            if !project.tracks().iter().flat_map(|t| t.chain()).any(|e| {
                e.id() == update.instance
                    && e.plugin_id().backend == PluginBackendKind::Clap
                    && !crate::graph::is_retained_self_clap(e.plugin_id())
            }) {
                continue;
            }
            let parameter_id = crate::graph::external_clap_parameter_id(&update.param_id)
                .ok_or_else(crate::graph::clap_edit_error)?;
            let event = float_plugin_sandbox::SandboxParameterEvent {
                sample_offset: 0,
                parameter_id,
                value: update.value,
            };
            if !graph
                .native_plugin_editor(update.instance)
                .is_some_and(|editor| {
                    editor.chain.is_clap_child() && editor.chain.parameter_event_is_valid(event)
                })
            {
                return Err(crate::graph::clap_edit_error().into());
            }
        }
        let roles = graph.resolved_plugin_roles();
        for effect in project.tracks().iter().flat_map(|t| t.chain()) {
            let id = effect.plugin_id();
            if id.backend == PluginBackendKind::Clap
                && !crate::graph::is_retained_self_clap(id)
                && !self
                    .bus
                    .project()
                    .tracks()
                    .iter()
                    .flat_map(|t| t.chain())
                    .any(|old| old.id() == effect.id() && old.plugin_id() == id)
                && !roles.iter().any(|(instance, _)| *instance == effect.id())
            {
                return Err(EngineServiceError::Graph(
                    GraphCompileError::UnsupportedProfile {
                        feature: "external CLAP insertion",
                        reason: "the isolated CLAP host could not prepare the requested instance or its audio ports",
                    },
                ));
            }
        }
        Ok(())
    }

    fn register_catalog_instruments(
        compiler: &GraphCompiler,
        bus: &mut CommandBus,
        batch: Option<&Batch>,
    ) {
        let mut plugins = bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .map(|effect| effect.plugin_id().clone())
            .collect::<Vec<_>>();
        if let Some(batch) = batch {
            for command in &batch.commands {
                let ids: &[String] = match command {
                    Command::InsertEffect(insert) => std::slice::from_ref(&insert.plugin_id),
                    Command::ReplacePluginChain(replace) => &replace.plugin_ids,
                    _ => continue,
                };
                for id in ids {
                    if let Some(id) = id.strip_prefix("clap:")
                        && compiler.external_clap.is_some()
                    {
                        plugins.push(float_core::PluginId {
                            backend: PluginBackendKind::Clap,
                            id: id.into(),
                        });
                    } else if let Some(id) = id.strip_prefix("vst3:") {
                        plugins.push(float_core::PluginId {
                            backend: PluginBackendKind::Vst3,
                            id: id.into(),
                        });
                    }
                }
            }
        }
        for id in plugins {
            let descriptor = match id.backend {
                PluginBackendKind::Vst3 => float_plugin::cached_vst3_descriptor(&id.id),
                PluginBackendKind::Clap => compiler
                    .external_clap
                    .as_ref()
                    .and_then(|catalog| catalog.resolve(&id.id)),
                _ => None,
            };
            if let Some(descriptor) = descriptor {
                if descriptor.capability == float_plugin::PluginCapability::Instrument {
                    bus.register_instruments([id]);
                } else {
                    bus.register_effects([id]);
                }
            }
        }
    }

    fn register_graph_instruments(bus: &mut CommandBus, project: &Project, graph: &CompiledGraph) {
        let roles = graph.resolved_plugin_roles();
        for effect in project.tracks().iter().flat_map(|track| track.chain()) {
            if let Some((_, instrument)) =
                roles.iter().find(|(instance, _)| *instance == effect.id())
            {
                if *instrument {
                    bus.register_instruments([effect.plugin_id().clone()]);
                } else {
                    bus.register_effects([effect.plugin_id().clone()]);
                }
            }
        }
    }

    /// Compiles an initial snapshot and constructs its Service/RT runtime.
    pub fn new(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(bus, media, event_capacity, GraphCompiler::new(), false)
    }

    fn new_with_compiler(
        mut bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        compiler: GraphCompiler,
        strict_supported_profile: bool,
    ) -> Result<Self, EngineServiceError> {
        Self::register_catalog_instruments(&compiler, &mut bus, None);
        let initial = compiler.compile(bus.project(), &media, 0)?;
        let project = bus.project().clone();
        Self::register_graph_instruments(&mut bus, &project, &initial);
        let peaks = media
            .iter()
            .map(|(media_id, buffer)| (*media_id, float_media::PeakPyramid::build(buffer)))
            .collect();
        let mut runtime = PlaybackRuntime::new(initial, event_capacity);
        if strict_supported_profile {
            runtime.restrict_parameter_events();
        }
        Ok(Self {
            bus,
            compiler,
            strict_supported_profile,
            media,
            peaks,
            runtime,
            next_generation: 1,
            history_log_dir: None,
            history_writer: None,
            revision_subscribers: Vec::new(),
            callback_timing: crate::CallbackTimingSummary::default(),
            export_active: Arc::new(AtomicBool::new(false)),
            export_cancel: Arc::new(AtomicBool::new(false)),
            export_manifest_dir: None,
            offline_graph: Arc::new(Mutex::new(None)),
            bulk_analysis_active: Arc::new(AtomicBool::new(false)),
            capture_touched_instances: None,
            capture_outcome_sequence: 0,
            plugin_editor_epochs: PluginEditorEpochs::default(),
            #[cfg(test)]
            capture_job_override: None,
            #[cfg(test)]
            capture_test_next: None,
            #[cfg(test)]
            capture_test_current: None,
        })
    }

    /// Constructs a runtime using the static semantic supported profile.
    pub fn new_with_strict_supported_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_strict_supported_profile(),
            true,
        )
    }

    /// Constructs the semantic profile with at most one Audio track fader lane.
    pub fn new_with_semantic_track_fader_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_semantic_track_fader_profile(),
            true,
        )
    }

    /// Constructs the runtime with project-local plug-in state resolution enabled.
    pub fn new_with_project_dir(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        project_dir: impl Into<PathBuf>,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_plugin_exclusions(bus, media, event_capacity, project_dir, Vec::new())
    }

    /// Constructs the multi-track semantic fader profile.
    pub fn new_with_semantic_multi_track_fader_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_semantic_multi_track_fader_profile(),
            true,
        )
    }

    /// Constructs the semantic compressor makeup automation profile.
    pub fn new_with_semantic_compressor_makeup_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_semantic_compressor_makeup_profile(),
            true,
        )
    }

    /// Constructs the semantic Audio track pan automation profile.
    pub fn new_with_semantic_track_pan_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_semantic_track_pan_profile(),
            true,
        )
    }

    /// Constructs the semantic Audio and Bus fader automation profile.
    pub fn new_with_semantic_bus_fader_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_semantic_bus_fader_profile(),
            true,
        )
    }

    /// Constructs the semantic Audio and Bus pan automation profile.
    pub fn new_with_semantic_bus_pan_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_semantic_bus_pan_profile(),
            true,
        )
    }

    /// Constructs the static semantic profile with self-EQ CLAP chains.
    pub fn new_with_semantic_self_clap_profile(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
    ) -> Result<Self, EngineServiceError> {
        Self::new_with_compiler(
            bus,
            media,
            event_capacity,
            GraphCompiler::new().with_semantic_self_clap_profile(),
            true,
        )
    }

    /// Constructs the opt-in semantic music-making runtime with project-local state.
    pub fn new_music_making_with_plugin_exclusions(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        project_dir: impl Into<PathBuf>,
        disabled_plugins: Vec<String>,
    ) -> Result<Self, EngineServiceError> {
        Self::new_project_with_profile(
            bus,
            media,
            event_capacity,
            project_dir,
            disabled_plugins,
            true,
            None,
        )
    }

    /// Constructs a project runtime without loading app-disabled plugin identifiers.
    pub fn new_with_plugin_exclusions(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        project_dir: impl Into<PathBuf>,
        disabled_plugins: Vec<String>,
    ) -> Result<Self, EngineServiceError> {
        Self::new_project_with_profile(
            bus,
            media,
            event_capacity,
            project_dir,
            disabled_plugins,
            false,
            None,
        )
    }

    /// Opts a Music service into isolated external CLAP processing. Other
    /// constructors do not load external CLAP, even when a scan cache exists.
    pub fn new_music_making_with_external_clap(
        bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        project_dir: impl Into<PathBuf>,
        disabled_plugins: Vec<String>,
        catalog: crate::ExternalClapCatalog,
    ) -> Result<Self, EngineServiceError> {
        Self::new_project_with_profile(
            bus,
            media,
            event_capacity,
            project_dir,
            disabled_plugins,
            true,
            Some(catalog),
        )
    }

    fn new_project_with_profile(
        mut bus: CommandBus,
        media: PlaybackMedia,
        event_capacity: usize,
        project_dir: impl Into<PathBuf>,
        disabled_plugins: Vec<String>,
        music_making: bool,
        external_clap: Option<crate::ExternalClapCatalog>,
    ) -> Result<Self, EngineServiceError> {
        let project_dir = project_dir.into();
        let mut compiler = GraphCompiler::with_project_dir(project_dir.clone())
            .with_disabled_plugins(disabled_plugins);
        compiler.external_clap = external_clap;
        let compiler = if music_making {
            compiler.with_semantic_music_making_profile()
        } else {
            compiler
        };
        Self::register_catalog_instruments(&compiler, &mut bus, None);
        let initial = compiler.compile(bus.project(), &media, 0)?;
        let project = bus.project().clone();
        Self::register_graph_instruments(&mut bus, &project, &initial);
        let peaks = media
            .iter()
            .map(|(media_id, buffer)| (*media_id, float_media::PeakPyramid::build(buffer)))
            .collect();
        let mut runtime = PlaybackRuntime::new(initial, event_capacity);
        if music_making {
            runtime.restrict_parameter_events();
        }
        Ok(Self {
            bus,
            compiler,
            strict_supported_profile: music_making,
            media,
            peaks,
            runtime,
            next_generation: 1,
            history_writer: open_history_writer(&project_dir),
            history_log_dir: Some(project_dir),
            revision_subscribers: Vec::new(),
            callback_timing: crate::CallbackTimingSummary::default(),
            export_active: Arc::new(AtomicBool::new(false)),
            export_cancel: Arc::new(AtomicBool::new(false)),
            export_manifest_dir: None,
            offline_graph: Arc::new(Mutex::new(None)),
            bulk_analysis_active: Arc::new(AtomicBool::new(false)),
            capture_touched_instances: None,
            capture_outcome_sequence: 0,
            plugin_editor_epochs: PluginEditorEpochs::default(),
            #[cfg(test)]
            capture_job_override: None,
            #[cfg(test)]
            capture_test_next: None,
            #[cfg(test)]
            capture_test_current: None,
        })
    }

    /// Sets the directory where durable export manifests are written.
    ///
    /// When unset, manifests are stored in a Float directory under the OS
    /// temporary directory rather than beside exported audio files.
    pub fn set_export_manifest_dir(&mut self, dir: impl Into<PathBuf>) {
        self.export_manifest_dir = Some(dir.into());
    }

    /// v3 §8.1 Phase 1: appends every committed transaction to `history.jsonl`.
    ///
    /// The log is an audit aid, never a required recovery path; append failures are
    /// therefore reported on stderr but do not fail the commit.
    pub fn enable_history_log(&mut self, project_dir: impl Into<PathBuf>) {
        let project_dir = project_dir.into();
        self.history_writer = open_history_writer(&project_dir);
        self.history_log_dir = Some(project_dir);
    }

    /// Blocks until every queued history line reached stable storage.
    ///
    /// Appends are otherwise synced in the background, so call this wherever the
    /// caller already expects to pay for durability: an explicit save or shutdown.
    pub fn flush_history_log(&self) {
        if let Some(writer) = &self.history_writer {
            writer.flush();
        }
    }

    fn log_committed_entry(&self, revision: ProjectRevision) {
        let Some(entry) = self.bus.history().last() else {
            return;
        };
        self.log_history_entry(entry, revision);
    }

    fn log_history_entry(&self, entry: &HistoryEntry, revision: ProjectRevision) {
        if self.history_log_dir.is_none() {
            return;
        }
        let actor = match entry.actor() {
            Actor::User => float_persist::HistoryActorLog::User,
            Actor::AI { session_id } => float_persist::HistoryActorLog::Ai {
                session_id: session_id.clone(),
            },
        };
        let record = float_persist::HistoryLogRecord {
            entry_id: entry.id().get(),
            revision: revision.get(),
            actor,
            label: entry.label().to_owned(),
            command_kinds: entry
                .forward_commands()
                .iter()
                .map(|command| kind_to_snake_case(command.kind()))
                .collect(),
            timestamp: entry.timestamp().get(),
            undo_group: entry
                .undo_group()
                .map(|group| float_persist::HistoryUndoGroupLog {
                    id: group.id.to_string(),
                    label: group.label.clone(),
                }),
        };
        // Queued rather than written here: an `fsync` per committed command used to
        // block this thread for milliseconds, stalling every UI query behind it.
        if let Some(writer) = &self.history_writer {
            writer.append(&record);
        } else if let Some(project_dir) = &self.history_log_dir
            && let Err(error) = float_persist::append_history_record(project_dir, &record)
        {
            eprintln!("float-engine: history.jsonl append failed: {error}");
        }
    }

    fn notify_revision(&mut self) {
        let revision = self.bus.revision();
        self.revision_subscribers
            .retain(|subscriber| subscriber.send(revision).is_ok());
    }

    fn mark_capture_parameter_updates(&mut self, updates: &[(InstanceId, String, f64)]) {
        if let Some(touched) = &mut self.capture_touched_instances {
            touched.extend(updates.iter().map(|update| update.0));
        }
    }

    /// Returns the current immutable project snapshot.
    pub fn project(&self) -> &float_core::Project {
        self.bus.project()
    }

    /// Returns the current committed revision.
    pub const fn revision(&self) -> ProjectRevision {
        self.bus.revision()
    }

    /// Checks one plug-in instance and its project revision without building a full snapshot.
    pub fn plugin_instance_revision(&self, instance: InstanceId) -> PluginInstanceRevision {
        PluginInstanceRevision {
            graph_generation: self.runtime.graph_generation(),
            revision: self.bus.revision(),
            exists: self
                .bus
                .project()
                .tracks()
                .iter()
                .any(|track| track.chain().iter().any(|effect| effect.id() == instance)),
        }
    }

    fn shared_history(&self) -> Arc<Vec<HistoryEntry>> {
        self.bus.shared_history()
    }

    /// Shares the immutable project and retained history for Tool API reads.
    pub fn snapshot(&self) -> EngineSnapshot {
        EngineSnapshot {
            instrument_conflicts: self.bus.instrument_conflicts(),
            graph_generation: self.runtime.graph_generation(),
            project: self.bus.project().clone(),
            revision: self.bus.revision(),
            history: self.shared_history(),
            history_cursor: self.bus.history_cursor(),
            plugin_health: self.runtime.plugin_health(),
            plugin_parameters: self.runtime.plugin_parameters(),
        }
    }

    /// Reads editor state and its parameter-specific commit fence atomically.
    pub fn plugin_editor_gesture_context(
        &self,
        instance: InstanceId,
        parameter: String,
        expected_processor: &crate::NativePluginEditor,
    ) -> Result<PluginEditorGestureContext, EngineServiceError> {
        let processor = self
            .runtime
            .native_plugin_editor(instance)
            .ok_or(EngineServiceError::PluginEditorGestureConflict)?;
        if !expected_processor.same_processor(&processor) {
            return Err(EngineServiceError::PluginEditorGestureConflict);
        }
        let effect = self
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
            .ok_or(EngineServiceError::PluginEditorGestureConflict)?;
        let backend = effect.plugin_id().backend;
        if !matches!(backend, PluginBackendKind::Au | PluginBackendKind::Vst3) {
            return Err(EngineServiceError::PluginEditorGestureConflict);
        }
        let metadata = self.runtime.plugin_parameters();
        let known = metadata.get(&instance).is_some_and(|parameters| {
            parameters.iter().any(|item| {
                let id = if backend == PluginBackendKind::Au {
                    item.id.to_string()
                } else {
                    format!("vst3:{}", item.id)
                };
                id == parameter
            })
        });
        if !known {
            return Err(EngineServiceError::PluginEditorGestureConflict);
        }
        Ok(PluginEditorGestureContext {
            snapshot: self.snapshot(),
            fence: PluginEditorGestureFence {
                instance,
                plugin_id: effect.plugin_id().clone(),
                parameter_epoch: self.plugin_editor_epochs.parameter(instance, &parameter),
                preset_epoch: self.plugin_editor_epochs.preset(instance),
                parameter,
                processor,
            },
        })
    }

    /// Validates and commits a native gesture inside this serialized Service operation.
    pub fn commit_plugin_editor_gesture(
        &mut self,
        fence: PluginEditorGestureFence,
        value: f64,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        let current_processor = self.runtime.native_plugin_editor(fence.instance);
        let same_plugin = self
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == fence.instance)
            .is_some_and(|effect| effect.plugin_id() == &fence.plugin_id);
        let valid_range = self
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == fence.instance)
            .and_then(|effect| {
                let backend = effect.plugin_id().backend;
                let parameter_id = fence
                    .parameter
                    .strip_prefix("vst3:")
                    .unwrap_or(&fence.parameter)
                    .parse::<u32>()
                    .ok()?;
                self.runtime
                    .plugin_parameters()
                    .get(&fence.instance)?
                    .iter()
                    .find(|metadata| metadata.id == parameter_id)
                    .map(|metadata| {
                        if backend == PluginBackendKind::Au {
                            (metadata.min_plain..=metadata.max_plain).contains(&value)
                        } else {
                            (0.0..=1.0).contains(&value)
                        }
                    })
            })
            .unwrap_or(false);
        if !value.is_finite()
            || !valid_range
            || !same_plugin
            || !plugin_editor_fence_matches(
                &fence,
                &self.plugin_editor_epochs,
                current_processor.as_ref(),
            )
        {
            return Err(EngineServiceError::PluginEditorGestureConflict);
        }
        self.apply_batch(
            Batch::new(
                "Adjust plugin parameter",
                vec![Command::SetEffectParam(float_core::SetEffectParam {
                    instance: fence.instance,
                    param_id: fence.parameter,
                    value,
                })],
            ),
            context,
        )
    }

    /// Captures the project chain and live graph bus metadata on the Service thread.
    pub fn plugin_bus_layout_snapshot(&self) -> PluginBusLayoutSnapshot {
        let tracks = self
            .bus
            .project()
            .tracks()
            .iter()
            .map(|track| PluginBusTrackProjection {
                track_id: track.id(),
                effects: track
                    .chain()
                    .iter()
                    .map(|effect| PluginBusEffectProjection {
                        instance_id: effect.id(),
                        plugin_id: effect.plugin_id().clone(),
                    })
                    .collect(),
            })
            .collect();
        PluginBusLayoutSnapshot {
            tracks,
            revision: self.bus.revision(),
            descriptors: self.runtime.plugin_bus_descriptors(),
        }
    }

    /// Phase 3.5: directly records a preference event to an intent's log.
    pub fn record_preference(
        &mut self,
        intent_id: float_core::CreativeIntentId,
        action: float_core::PreferenceAction,
        timestamp_ms: i64,
    ) {
        if self.bus.record_preference(intent_id, action, timestamp_ms) {
            let revision = self.bus.revision();
            for subscriber in &self.revision_subscribers {
                let _ = subscriber.send(revision);
            }
        }
    }

    /// Kills one sandbox child process for crash-containment regression tests.
    #[doc(hidden)]
    pub fn kill_sandbox_child_for_test(&self, instance_id: float_core::InstanceId) -> bool {
        self.runtime.kill_sandbox_child_for_test(instance_id)
    }

    /// Returns runtime-only transport control.
    pub fn transport(&self) -> TransportControl {
        self.runtime.transport()
    }

    /// Returns the master output tap handle for capture-based verification.
    pub fn output_tap(&self) -> crate::OutputTap {
        self.runtime.output_tap()
    }

    /// Returns the Service-side preallocated event producer.
    pub fn event_sender(&mut self) -> &mut RtEventSender {
        self.runtime.event_sender()
    }

    /// Detaches the one RT processor that an output backend callback owns.
    pub fn take_rt_processor(&mut self) -> Option<RtProcessor> {
        self.runtime.take_rt_processor()
    }

    /// Detaches the RT processor with `config` and the automatic live callback budget.
    #[cfg(test)]
    pub(crate) fn take_rt_processor_with_live_budget_pool(
        &mut self,
        config: WorkerPoolConfig,
    ) -> Option<RtProcessor> {
        self.runtime.take_rt_processor_with_live_budget_pool(config)
    }

    /// Detaches the one RT processor with an opt-in deadline-aware worker pool.
    pub fn take_rt_processor_with_worker_pool(
        &mut self,
        config: WorkerPoolConfig,
    ) -> Option<RtProcessor> {
        self.runtime.take_rt_processor_with_worker_pool(config)
    }

    /// Reads the actual worker scheduling reports retained by the playback runtime.
    pub fn worker_scheduling_diagnostics(&self) -> Option<crate::SchedulingDiagnostics> {
        self.runtime.worker_scheduling_diagnostics()
    }

    /// Reports whether explicit worker-pool construction succeeded or was rejected.
    pub fn worker_pool_construction(&self) -> WorkerPoolConstruction {
        self.runtime.worker_pool_construction()
    }

    /// Returns Service-side master loudness and true-peak analysis.
    pub fn master_meter(&self) -> crate::MasterMeterSnapshot {
        self.runtime.master_meter()
    }

    /// Returns the latest Service-side master spectrum.
    pub fn master_spectrum(&self) -> crate::MasterSpectrumSnapshot {
        self.runtime.master_spectrum()
    }

    /// Drains accumulated built-in dynamics gain reduction.
    pub fn take_gain_reduction_meters(&self) -> Vec<crate::GainReductionSnapshot> {
        self.runtime.take_gain_reduction_meters()
    }

    /// Reads one built-in instance's editor meters; `None` when it has no live tap.
    pub fn instance_meters(&self, instance: InstanceId) -> Option<crate::InstanceMeterSnapshot> {
        self.runtime.instance_meters(instance)
    }

    /// Auditions a built-in effect parameter without CommandBus, revision or history.
    ///
    /// The value must lie inside the parameter's catalog range. Latency-changing and
    /// automated parameters are refused. Callers finish every gesture by committing
    /// through CommandBus or by previewing the committed value again.
    pub fn preview_effect_parameter(
        &self,
        instance: InstanceId,
        parameter: &str,
        value: f64,
    ) -> bool {
        if self.strict_supported_profile && !self.compiler.is_music_making_profile() {
            return false;
        }
        let Some(effect) = self
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
        else {
            return false;
        };
        if effect.plugin_id().backend != PluginBackendKind::BuiltIn || !value.is_finite() {
            return false;
        }
        let in_range = float_core::builtin_effect_parameters(&effect.plugin_id().id)
            .and_then(|catalog| catalog.iter().find(|metadata| metadata.id == parameter))
            .is_some_and(|metadata| (metadata.min..=metadata.max).contains(&value));
        in_range
            && self
                .runtime
                .preview_effect_parameter(instance, parameter, value)
    }

    /// Auditions a value on an active automation lane through its normal RT write path.
    pub fn preview_automation_value(
        &mut self,
        target: AutomationTarget,
        value: f64,
        end: bool,
    ) -> Result<bool, EngineServiceError> {
        if (self.strict_supported_profile && !self.compiler.is_music_making_profile())
            || !value.is_finite()
        {
            return Ok(false);
        }
        let project = self.bus.project();
        let active = project.tracks().iter().any(|track| {
            track.automation().iter().any(|lane| {
                lane.target() == &target
                    && lane.state() == &AutomationLaneState::Active
                    && !lane.points().is_empty()
            })
        });
        if !active {
            return Ok(false);
        }
        let write = if end {
            AutomationWrite::TouchEnd
        } else {
            AutomationWrite::Touch
        };
        let event = match &target {
            AutomationTarget::TrackFader { track } => {
                if !end && !float_core::is_track_gain_db_valid(value) {
                    return Ok(false);
                }
                if end && float_core::Db::new(value).is_err() {
                    return Ok(false);
                }
                RtEvent::SetParam {
                    track: *track,
                    parameter: crate::RtTrackParameter::GainDb,
                    value,
                    write: Some(write),
                }
            }
            AutomationTarget::TrackPan { track } => {
                if !(-1.0..=1.0).contains(&value) {
                    return Ok(false);
                }
                RtEvent::SetParam {
                    track: *track,
                    parameter: crate::RtTrackParameter::Pan,
                    value,
                    write: Some(write),
                }
            }
            AutomationTarget::Plugin {
                instance_id,
                plugin_id,
                param_id,
                ..
            } => {
                let effect = project
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .find(|effect| effect.id() == *instance_id && effect.plugin_id() == plugin_id);
                let Some(_effect) = effect else {
                    return Ok(false);
                };
                let parameter = match plugin_id.backend {
                    PluginBackendKind::BuiltIn => {
                        if !self
                            .runtime
                            .automation_parameter_is_latency_safe(*instance_id, param_id)
                        {
                            return Ok(false);
                        }
                        let valid = float_core::builtin_effect_parameters(&plugin_id.id)
                            .and_then(|catalog| {
                                catalog.iter().find(|metadata| metadata.id == param_id)
                            })
                            .is_some_and(|metadata| (metadata.min..=metadata.max).contains(&value));
                        let Some(parameter) = RtPluginParameter::from_builtin_id(param_id) else {
                            return Ok(false);
                        };
                        if !valid {
                            return Ok(false);
                        }
                        parameter
                    }
                    PluginBackendKind::Clap => {
                        let parameter_id = match (plugin_id.id.as_str(), param_id.as_str()) {
                            ("dev.floatdaw.self-eq", "low_gain_db") => Some(0),
                            ("dev.floatdaw.self-eq", "mid_gain_db") => Some(1),
                            ("dev.floatdaw.self-eq", "mid_frequency_hz") => Some(2),
                            ("dev.floatdaw.self-eq", "high_gain_db") => Some(3),
                            ("dev.floatdaw.self-comp", "threshold_db") => Some(0),
                            ("dev.floatdaw.self-comp", "ratio") => Some(1),
                            ("dev.floatdaw.self-comp", "attack_ms") => Some(2),
                            ("dev.floatdaw.self-comp", "release_ms") => Some(3),
                            ("dev.floatdaw.self-comp", "makeup_gain_db") => Some(4),
                            _ => None,
                        };
                        let Some(parameter_id) = parameter_id else {
                            return Ok(false);
                        };
                        let catalog = match plugin_id.id.as_str() {
                            "dev.floatdaw.self-eq" => float_dsp::EQ_PARAMETERS,
                            "dev.floatdaw.self-comp" => float_dsp::COMPRESSOR_PARAMETERS,
                            _ => return Ok(false),
                        };
                        let valid = catalog
                            .iter()
                            .find(|metadata| metadata.id == param_id)
                            .is_some_and(|metadata| (metadata.min..=metadata.max).contains(&value));
                        if !valid {
                            return Ok(false);
                        }
                        RtPluginParameter::ClapParamId(parameter_id)
                    }
                    PluginBackendKind::Au | PluginBackendKind::Vst3 => {
                        let raw = param_id
                            .strip_prefix("vst3:")
                            .or_else(|| param_id.strip_prefix("au:"))
                            .unwrap_or(param_id);
                        let Ok(id) = raw.parse::<u32>() else {
                            return Ok(false);
                        };
                        let metadata_map = self.runtime.plugin_parameters();
                        let Some(metadata) = metadata_map
                            .get(instance_id)
                            .and_then(|items| items.iter().find(|item| item.id == id))
                        else {
                            return Ok(false);
                        };
                        let valid = if plugin_id.backend == PluginBackendKind::Au {
                            (metadata.min_plain..=metadata.max_plain).contains(&value)
                        } else {
                            (0.0..=1.0).contains(&value)
                        };
                        if !valid {
                            return Ok(false);
                        }
                        if plugin_id.backend == PluginBackendKind::Au {
                            RtPluginParameter::AuParamId(id)
                        } else {
                            RtPluginParameter::Vst3ParamId(id)
                        }
                    }
                };
                RtEvent::SetPluginParam {
                    instance: *instance_id,
                    parameter,
                    value,
                    write,
                }
            }
        };
        if self.compiler.is_music_making_profile() {
            return Ok(self.runtime.publish_music_automation_event(BlockEvent {
                sample_offset: 0,
                event,
            })?);
        }
        self.runtime.event_sender().send(
            1,
            BlockEvent {
                sample_offset: 0,
                event,
            },
        )?;
        Ok(true)
    }

    /// Plays one note on a built-in or sandboxed instrument for audition, off the timeline.
    ///
    /// A velocity of zero releases the note. Nothing is written to the project,
    /// so auditioning a pad costs no revision, history entry or publish.
    pub fn trigger_instrument_note(
        &mut self,
        instance: InstanceId,
        note: u8,
        velocity: u8,
    ) -> bool {
        if note > 127 || velocity > 127 {
            return false;
        }
        let Some(effect) = self
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
        else {
            return false;
        };
        self.runtime
            .trigger_instrument_note(effect.id(), note, velocity)
    }

    /// Prevalidates a transaction against a playable draft, then commits and publishes it.
    pub fn apply_batch(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        self.apply_batch_inner(batch, context)
    }

    // Complete the history plan before reserving publication. An explicit override
    // does not depend on the snapshot; a missing one needs the exact restored value.
    fn plan_lane_releases(
        &self,
        before: &Project,
        after: &Project,
        restores: &mut ClapRestores,
    ) -> ClapLaneRebuilds {
        let mut rebuild = plan_native_releases(
            before,
            |lane| self.runtime.lane_skipped(lane),
            after,
            |id| {
                self.runtime
                    .native_plugin_editor(id)
                    .map(|editor| editor.chain)
            },
        );
        if self.compiler.external_clap.is_none() {
            return rebuild;
        }
        let mut released = HashSet::new();
        let active = |project: &Project| {
            project
                .tracks()
                .iter()
                .flat_map(|t| t.automation())
                .filter(|lane| {
                    lane.state() == &AutomationLaneState::Active && !lane.points().is_empty()
                })
                .filter_map(|lane| match lane.target() {
                    AutomationTarget::Plugin {
                        instance_id,
                        plugin_id,
                        param_id,
                        ..
                    } if plugin_id.backend == PluginBackendKind::Clap
                        && !self.runtime.lane_skipped(lane) =>
                    {
                        Some((*instance_id, param_id.clone()))
                    }
                    _ => None,
                })
                .collect::<HashSet<_>>()
        };
        let remaining = active(after);
        for (instance, key) in active(before).difference(&remaining) {
            let Some((track, old)) = before.tracks().iter().find_map(|track| {
                track
                    .chain()
                    .iter()
                    .find(|e| e.id() == *instance)
                    .map(|e| (track.id(), e))
            }) else {
                continue;
            };
            let Some(next) = after
                .track(track)
                .and_then(|track| track.chain().iter().find(|e| e.id() == *instance))
            else {
                continue;
            };
            let Some(editor) = self.runtime.native_plugin_editor(*instance) else {
                continue;
            };
            if !editor.chain.is_clap_child()
                || next.plugin_id() != old.plugin_id()
                || next.state_ref() != old.state_ref()
                || next.stable_slot_id() != old.stable_slot_id()
            {
                continue;
            }
            let Some(id) = crate::graph::external_clap_parameter_id(key) else {
                continue;
            };
            released.insert(*instance);
            let plan = restores.entry(*instance).or_insert_with(|| ClapRestore {
                chain: editor.chain.clone(),
                values: HashMap::new(),
                lanes: HashSet::new(),
            });
            if old.params().get(key) != next.params().get(key) {
                // This released ID is handled by the explicit edit or the history restore.
                continue;
            }
            let value = next.params().get(key).copied().or_else(|| {
                editor
                    .chain
                    .clap_initial_value(next.state_ref().map(|v| v.hash.as_str()), id)
            });
            if let Some(value) = value {
                plan.values.insert(id, value);
                plan.lanes.insert(id);
            } else {
                rebuild.instances.insert(*instance);
            }
        }
        rebuild.finish(restores, &released, |id| {
            match (clap_edit_effect(before, id), clap_edit_effect(after, id)) {
                (Some(old), Some(next)) => changed_clap_parameters(old, next)
                    .filter_map(|(key, _)| crate::graph::external_clap_parameter_id(key))
                    .collect(),
                _ => Vec::new(),
            }
        });
        // A released lane whose value changed may have no separate update.
        restores.retain(|_, plan| !plan.values.is_empty());
        rebuild
    }

    fn compile_clap_edit(
        &self,
        compiler: &GraphCompiler,
        project: &Project,
        pool: crate::graph::BuiltinProcessorPool,
        rebuild: &ClapLaneRebuilds,
    ) -> Result<CompiledGraph, EngineServiceError> {
        let mut binaries = Vec::with_capacity(rebuild.required.len());
        for (&id, plan) in &rebuild.required {
            let effect =
                clap_edit_effect(project, id).ok_or(EngineServiceError::ClapRestoreUnavailable)?;
            let binary = pool
                .clap_replacement_source_binary(effect, &plan.chain)
                .ok_or(EngineServiceError::ClapRestoreUnavailable)?;
            if !plan
                .chain
                .clap_edit_replacement_ready(effect.state_ref().map(|s| s.hash.as_str()))
            {
                return Err(EngineServiceError::ClapRestoreUnavailable);
            }
            binaries.push((id, binary));
        }
        let graph = compiler.compile_reusing(
            project,
            &self.media,
            self.next_generation,
            &pool
                .with_lane_edits(rebuild.native.keys().copied())
                .without_foreign_instances(rebuild.instances.iter().copied())
                .with_attempt_local_clap_starts(rebuild.required.keys().copied()),
        )?;
        if binaries
            .iter()
            .any(|(id, binary)| !graph.matches_clap_replacement_binary(*id, binary))
        {
            return Err(EngineServiceError::ClapRestoreUnavailable);
        }
        rebuild.check_chains(project, &graph)?;
        Ok(graph)
    }

    fn plan_clap_updates(
        &self,
        before: &Project,
        after: &Project,
        graph: Option<&CompiledGraph>,
        mut restores: ClapRestores,
    ) -> Result<ClapUpdates, EngineServiceError> {
        let mut clap_updates = Vec::new();
        if self.compiler.external_clap.is_some()
            && let Some(graph) = graph
        {
            for effect in after.tracks().iter().flat_map(|t| t.chain()) {
                if effect.plugin_id().backend != PluginBackendKind::Clap {
                    continue;
                }
                let Some(editor) = graph.native_plugin_editor(effect.id()) else {
                    continue;
                };
                if !editor.chain.is_clap_child()
                    || !self
                        .runtime
                        .native_plugin_editor(effect.id())
                        .is_some_and(|old| editor.same_processor(&old))
                {
                    continue;
                }
                let Some(old) = before
                    .tracks()
                    .iter()
                    .flat_map(|t| t.chain())
                    .find(|e| e.id() == effect.id())
                else {
                    continue;
                };
                let start = clap_updates.len();
                for (key, value) in changed_clap_parameters(old, effect) {
                    let parameter_id = crate::graph::external_clap_parameter_id(key)
                        .ok_or_else(crate::graph::clap_edit_error)?;
                    if restores
                        .get(&effect.id())
                        .is_some_and(|plan| plan.values.contains_key(&parameter_id))
                    {
                        continue;
                    }
                    clap_updates.push((
                        editor.chain.clone(),
                        float_plugin_sandbox::SandboxParameterEvent {
                            sample_offset: 0,
                            parameter_id,
                            value,
                        },
                        None,
                    ));
                }
                if let Some(plan) = restores.remove(&effect.id()) {
                    plan.check_chain(&editor.chain)?;
                    plan.check_values(effect)?;
                    for (&parameter_id, &value) in &plan.values {
                        clap_updates.push((
                            editor.chain.clone(),
                            float_plugin_sandbox::SandboxParameterEvent {
                                parameter_id,
                                sample_offset: 0,
                                value,
                            },
                            Some(plan.lanes.contains(&parameter_id)),
                        ));
                    }
                }
                if !editor.chain.can_queue_clap_parameters(
                    clap_updates[start..].iter().map(|(_, e, _)| e.parameter_id),
                ) {
                    return Err(crate::graph::clap_edit_error().into());
                }
            }
        }
        // Only non-adopted tenants remain. A lane release repairs the old child,
        // not its replacement. Missing-key Undo still requires delivery (#189).
        if restores.values().any(ClapRestore::has_required_values) {
            return Err(EngineServiceError::ClapRestoreUnavailable);
        }
        Ok(clap_updates)
    }
    fn deliver_clap_updates<G>(&self, updates: ClapUpdates, guards: G) -> Option<G> {
        let playing = self.transport().is_playing() || self.transport().is_recording();
        let flushes: Vec<_> = updates
            .iter()
            .filter_map(|(chain, event, restore)| chain.stage_clap_edit(*event, playing, *restore))
            .collect();
        if flushes.is_empty() {
            return Some(guards);
        }
        // Reserve the entire batch before letting the callback drain any ID.
        drop(guards);
        for flush in flushes {
            flush();
        }
        None
    }

    // Reuse a parent's value only for a destination still released by this edit.
    fn freeze_lanes(
        &self,
        mut batch: Batch,
        context: &ApplyContext,
    ) -> Result<Batch, EngineServiceError> {
        use crate::graph::sandbox_parameter_id as key;
        use Command::{ClearAutomation, DeleteAutomationPoint, LoadPluginPreset, SetEffectParam};
        let accepts = |id, k, value| {
            self.runtime.native_plugin_editor(id).is_some_and(|e| {
                let params = e.chain.plugin_parameters();
                e.chain.parameter_event_is_valid(lane_event(k, value))
                    && (params.is_empty() || params.iter().any(|p| p.id == k && !p.read_only))
            })
        };
        let (writes, frozen) = context.lane_writes();
        if frozen {
            for c in writes {
                if let SetEffectParam(x) = c
                    && !key(&x.param_id).is_some_and(|k| accepts(x.instance, k, x.value))
                {
                    return Err(EngineServiceError::GraphPublicationConflict);
                }
            }
            return Ok(batch);
        }
        if !batch
            .commands
            .iter()
            .any(|c| matches!(c, ClearAutomation(_) | DeleteAutomationPoint(_)))
        {
            return Ok(batch);
        }
        let pos = self.transport().position();
        let inherited = |id, k, lane: &float_core::AutomationLane| {
            writes.iter().find_map(|c| match c {
                SetEffectParam(x) if x.instance == id && key(&x.param_id) == Some(k) => {
                    native_lanes(self.project())
                        .any(|(dest, old, _)| dest == (id, k) && old == lane)
                        .then_some(x.value)
                }
                _ => None,
            })
        };
        let mut writes = std::collections::BTreeMap::new();
        let after = self.bus.preview_steps(batch.clone(), context, |p, c| {
            let target = match c {
                ClearAutomation(x) => &x.target,
                DeleteAutomationPoint(x) => &x.target,
                SetEffectParam(x) => {
                    if let Some(k) = key(&x.param_id) {
                        writes.remove(&(x.instance.as_uuid(), k));
                    }
                    return;
                }
                LoadPluginPreset(x) => {
                    writes.retain(|(id, _), _| *id != x.instance.as_uuid());
                    return;
                }
                _ => return,
            };
            for ((id, k), lane, name) in native_lanes(p) {
                if self.runtime.lane_skipped(lane) {
                    continue;
                }
                if target.split_once(':').is_some_and(|(i, n)| {
                    n == name && uuid::Uuid::parse_str(i).ok() == Some(id.as_uuid())
                }) && let Some(value) =
                    inherited(id, k, lane).or_else(|| crate::graph::lane_value(p, lane, pos))
                    && let Some(e) = clap_edit_effect(p, id)
                    && accepts(id, k, value)
                {
                    let identity = (e.stable_slot_id().to_owned(), e.plugin_id().clone());
                    let data = (identity, name.to_owned(), value);
                    writes.insert((id.as_uuid(), k), data);
                }
            }
        })?;
        for (dest, _, _) in native_lanes(&after) {
            writes.remove(&(dest.0.as_uuid(), dest.1));
        }
        for ((uuid, k), ((slot, plugin), name, value)) in writes {
            let instance = InstanceId::from_uuid(uuid);
            if let Some(e) = clap_edit_effect(&after, instance)
                && e.plugin_id() == &plugin
                && e.stable_slot_id() == slot
            {
                let existing = e.params().keys().find(|n| key(n) == Some(k));
                let param_id = existing.cloned().unwrap_or(name);
                batch
                    .commands
                    .push(SetEffectParam(float_core::SetEffectParam {
                        instance,
                        param_id,
                        value,
                    }));
            }
        }
        Ok(batch)
    }

    fn apply_batch_inner(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        if context.mode() != ApplyMode::Execute {
            return Err(EngineServiceError::ExecuteContextRequired);
        }
        let count = batch.commands.len();
        let batch = self.freeze_lanes(batch, &context)?;
        let context = if context.lane_writes().1 {
            context
        } else {
            context.frozen(batch.commands[count..].to_vec())
        };
        // The self-CLAP profile already refuses foreign processors with its own error.
        if !self.compiler.is_semantic_self_clap_profile() {
            refuse_unhosted_clap_insertion(&self.compiler, &batch)?;
        }
        let force_rebuild = self.runtime.pdc_failure().is_some();
        let mut staged_bus = self.bus.clone();
        if batch.commands.iter().any(|command| {
            matches!(
                command,
                Command::InsertEffect(_) | Command::ReplacePluginChain(_)
            )
        }) {
            Self::register_catalog_instruments(&self.compiler, &mut staged_bus, Some(&batch));
        }
        let proposal_context = ApplyContext::propose(
            context.actor().clone(),
            context.timestamp(),
            context.policy().clone(),
        )
        .with_confirmation(context.confirmed());
        let parameter_only = batch.commands.iter().all(|command| {
            !command.kind().is_structural()
                && !matches!(
                    command,
                    Command::SetTrackParam(float_core::SetTrackParam {
                        value: float_core::TrackParam::PitchBendRange(_),
                        ..
                    })
                )
                && matches!(
                    command,
                    Command::SetTrackParam(_)
                        | Command::SetClipGain(_)
                        | Command::SetEffectParam(_)
                        | Command::SetEffectEnabled(_)
                        | Command::RenameTrack(_)
                        | Command::SetCreativeIntent(_)
                        | Command::SetCreativeIntentVector(_)
                )
        });
        let loop_only = !batch.commands.is_empty()
            && batch
                .commands
                .iter()
                .all(|command| matches!(command, Command::SetLoopRegion(_)));
        let mix_only = commands_are_mix_only(&batch.commands);
        let metadata_only = commands_are_metadata_only(&batch.commands);
        let capture_edits = batch
            .commands
            .iter()
            .filter_map(|command| match command {
                Command::SetEffectParam(edit) => Some(edit.instance),
                Command::SetEffectEnabled(edit) => Some(edit.instance),
                Command::SetPluginMedia(edit) => Some(edit.instance),
                Command::LoadPluginPreset(edit) => Some(edit.instance),
                _ => None,
            })
            .collect::<Vec<_>>();
        // Explicit loading must restore even an identical state_ref: the vendor
        // UI may have changed opaque live state before its capture reaches the
        // project. Persistence maintenance uses its separate bus-only path.
        let preset_reloads = batch
            .commands
            .iter()
            .filter_map(|command| match command {
                Command::LoadPluginPreset(edit) => Some(edit.instance),
                _ => None,
            })
            .collect::<Vec<_>>();
        let gesture_epoch_commands = batch
            .commands
            .iter()
            .filter(|command| {
                matches!(
                    command,
                    Command::SetEffectParam(_) | Command::LoadPluginPreset(_)
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        let effect_updates = batch
            .commands
            .iter()
            .map(|command| match command {
                Command::SetEffectParam(update) => {
                    Some((update.instance, update.param_id.clone(), update.value))
                }
                _ => None,
            })
            .collect::<Option<Vec<_>>>();
        let effect_enabled_updates = batch
            .commands
            .iter()
            .map(|command| match command {
                Command::SetEffectEnabled(update) => Some((update.instance, update.enabled)),
                _ => None,
            })
            .collect::<Option<Vec<_>>>();
        let ApplyBatchResult::Proposed(mut draft) =
            staged_bus.apply_batch(batch.clone(), proposal_context.clone())?
        else {
            unreachable!("propose context must return a draft");
        };
        let live = if metadata_only {
            Vec::new()
        } else {
            self.runtime.live_external_instances()
        };
        let mut retiring = self.retiring_external_instances(draft.project(), &live);
        // An explicit preset load replaces the live processor even though its slot
        // survives. Capture outgoing opaque state that no command recorded, so
        // Undo of the load returns to it instead of the older committed state_ref.
        for instance in self.preset_replaced_external_instances(&preset_reloads, &live) {
            if !retiring.contains(&instance) {
                retiring.push(instance);
            }
        }
        if context.confirmation_target_only() {
            if retiring.is_empty()
                && !batch.commands.iter().any(|command| {
                    float_core::command_capability(command.kind()).permission_class()
                        == float_core::PermissionClass::Destructive
                })
            {
                return Err(EngineServiceError::NoConfirmationTarget);
            }
            if !context.confirmed() {
                return Err(CommandError::ConfirmationRequired {
                    kind: None,
                    unavailable_plugins: Vec::new(),
                }
                .into());
            }
        }
        if metadata_only {
            // View/project annotations are ordinary persisted, undoable commands,
            // but never a request to recover, capture or publish the audio graph.
            let result = staged_bus.commit_draft(draft, context)?;
            self.bus = staged_bus;
            self.log_committed_entry(result.revision());
            self.notify_revision();
            return Ok(result);
        }
        self.compiler
            .validate_self_clap_rebuild(self.bus.project(), draft.project())?;
        if loop_only {
            self.compiler.validate_music_loop_edit(draft.project())?;
        }
        // An explicit preset load can reload native state even when the reference
        // equals the current one. Recovery likewise cannot reuse a failed graph.
        if self.compiler.is_semantic_self_clap_profile()
            && (force_rebuild || !preset_reloads.is_empty())
        {
            return Err(EngineServiceError::PluginStateCaptureRequired);
        }
        // CLAP chains own their processors and are reconstructed as a unit. Capture
        // their fresh state before any possible rebuild. Copied sandbox instances
        // also need fresh blobs: a clone cannot adopt its source's live processor.
        // Validate the original request before contacting vendors or writing blobs.
        let copy_sources = batch
            .commands
            .iter()
            .filter_map(|command| match command {
                Command::DuplicateTracks(copy) => Some(copy.tracks.as_slice()),
                _ => None,
            })
            .flatten()
            .copied()
            .collect::<Vec<_>>();
        // A CLAP edit belongs in the Service-to-RT queue, after begin_block has
        // cleared the hosted block buffers. Plan the entire batch before touching
        // any queue/atomics; failed admission must not leave a partial live edit.
        let queued_path = parameter_only && !self.live_clap_instances().is_empty();
        let queued_edit = queued_path
            .then(|| self.plan_queued_parameter_edit(&batch, draft.project()))
            .flatten();
        let may_rebuild = self.strict_supported_profile
            || force_rebuild
            || !parameter_only
            || (mix_only && !self.runtime.can_update_mix_parameters(draft.project()))
            || (queued_path && queued_edit.is_none());
        let required = staged_bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| {
                track.chain().iter().filter_map(|effect| {
                    (live.contains(&effect.id())
                        && (retiring.contains(&effect.id())
                            || force_rebuild
                            || copy_sources.contains(&track.id())
                            || (may_rebuild
                                && crate::graph::is_retained_self_clap(effect.plugin_id()))))
                    .then_some(effect.id())
                })
            })
            .collect::<Vec<_>>();
        if !required.is_empty() {
            // Proposal permissions intentionally allow suggesting edits which a
            // principal cannot execute. Run the existing execute pipeline on a
            // detached clone before capture invokes any vendor or writes a blob.
            let mut permission_probe = staged_bus.clone();
            permission_probe.commit_draft(draft.clone(), context.clone())?;
        }
        let capture = self.stage_live_states_with_retirement(
            &mut staged_bus,
            &required,
            &retiring,
            context.policy().allow_destructive(),
            context.confirmed(),
            None,
        )?;
        if capture.is_some() {
            let ApplyBatchResult::Proposed(updated) =
                staged_bus.apply_batch(batch, proposal_context)?
            else {
                unreachable!("propose context must return a draft");
            };
            draft = updated;
        }
        let mut foreign_parameter_updates = if mix_only {
            Vec::new()
        } else {
            committed_foreign_parameter_updates(staged_bus.project(), draft.project())
        };
        // Callback adoption stays reserved from processor selection through publication.
        let mut publication = None;
        let compiler = self.edit_graph_compiler(capture.as_ref());
        let mut restores = ClapRestores::new();
        let mut rebuild =
            self.plan_lane_releases(staged_bus.project(), draft.project(), &mut restores);
        restores.retain(|id, _| !force_rebuild && !preset_reloads.contains(id));
        rebuild
            .required
            .retain(|id, _| !force_rebuild && !preset_reloads.contains(id));
        if !rebuild.required.is_empty() {
            staged_bus
                .clone()
                .commit_draft(draft.clone(), context.clone())?;
        }
        let graph = if force_rebuild {
            publication = Some(self.runtime.begin_publication(staged_bus.project())?);
            // A failed active graph may contain a dynamic vendor latency report that
            // exceeds its delay buffers. Never adopt processors or raw runtime state
            // from that graph while preparing the recovery candidate.
            Some(compiler.compile(draft.project(), &self.media, self.next_generation)?)
        } else if loop_only || (parameter_only && !may_rebuild) {
            // A mix-only edit the live graph cannot apply already sets may_rebuild.
            None
        } else {
            let reserved =
                publication.insert(self.runtime.begin_publication(staged_bus.project())?);
            Some(
                self.compile_clap_edit(
                    &compiler,
                    draft.project(),
                    self.runtime
                        .publication_pool(reserved, staged_bus.project())
                        .with_foreign_mutable_updates()
                        .without_foreign_instances(preset_reloads.iter().copied()),
                    &rebuild,
                )?,
            )
        };
        self.validate_external_edits(draft.project(), graph.as_ref(), &gesture_epoch_commands)?;
        if let Some(graph) = &graph {
            if let Some(error) = graph.last_pdc_failure() {
                return Err(EngineServiceError::Graph(error));
            }
            Self::register_graph_instruments(&mut staged_bus, draft.project(), graph);
            staged_bus.validate_draft_instruments(&draft)?;
        }
        let clap_updates = self.plan_clap_updates(
            staged_bus.project(),
            draft.project(),
            graph.as_ref(),
            restores,
        )?;
        // Publishing an identical graph would tie a pure control edit to adoption:
        // the callback waits for every shared helper, and an immediate seek/stop
        // makes that adoption drop the staged audio.
        // Keep the candidate for validation and admission, not publication.
        let retained_clap_only = !force_rebuild
            && capture.is_none()
            && effect_updates.as_ref().is_some_and(|updates| {
                !updates.is_empty()
                    && updates.iter().all(|(id, _, _)| {
                        graph
                            .as_ref()
                            .and_then(|g| g.native_plugin_editor(*id))
                            .is_some_and(|editor| {
                                editor.chain.is_clap_child()
                                    && self
                                        .runtime
                                        .native_plugin_editor(*id)
                                        .is_some_and(|old| editor.same_processor(&old))
                            })
                    })
            });
        let result = staged_bus.commit_draft(draft, context)?;
        // Do not commit a generation that the callback can only defer forever.
        // Validate retained helper receipts while the old graph is still authoritative;
        // failed admission reopens it, without changing project/history/transport.
        let activation_guard = graph
            .as_ref()
            .map(|graph| {
                self.runtime
                    .prepare_graph_activation(
                        graph,
                        capture.as_ref().map(|capture| &capture.control_guard),
                    )
                    .map_err(EngineServiceError::from)
            })
            .transpose()?;
        let graph_rebuilt = graph.is_some();
        if let Some(graph) = &graph {
            rebuild.recheck_after_activation(&self.runtime, staged_bus.project(), graph)?;
        }
        self.seal_retirement_capture(capture.as_ref(), graph.as_ref())?;
        self.bus = staged_bus;
        if let Some(graph) = graph {
            rebuild.deliver_native(&graph);
            let publication = publication.expect("every compiled graph has a reservation");
            // The publication reservation keeps adoption stable. A pending graph
            // still owns the quiesce receipt: reopening its gates here loses it.
            if retained_clap_only
                && matches!(activation_guard, Some(Some(_)))
                && self.runtime.keeps_shared_streams(&graph)
                && {
                    let status = self.runtime.activation_status();
                    status.callback_active_generation == Some(status.published_generation)
                }
            {
                self.runtime.abort_graph_activation(&graph);
                drop(publication);
            } else {
                self.runtime.publish_reserved(publication, graph);
                self.next_generation = self.next_generation.saturating_add(1);
            }
        }
        self.commit_edit_capture(capture.as_ref());
        self.plugin_editor_epochs
            .advance_commands(&gesture_epoch_commands);
        let _guards = self.deliver_clap_updates(clap_updates, (activation_guard, capture));
        if let Some(touched) = &mut self.capture_touched_instances {
            touched.extend(capture_edits);
        }
        if graph_rebuilt {
            foreign_parameter_updates.retain(|(id, _, _)| !rebuild.native.contains_key(id));
            self.apply_committed_foreign_parameter_updates(&foreign_parameter_updates)?;
        } else if loop_only {
            let region = self.bus.project().loop_region();
            self.runtime
                .transport()
                .set_loop(region.enabled(), region.start(), region.end());
        } else if let Some(edit) = queued_edit {
            // The serialized Service is the only producer. The consumer can only
            // free FIFO slots after preflight, so these sends cannot overflow.
            for event in edit.events {
                self.runtime
                    .event_sender()
                    .send(1, event)
                    .expect("preflighted parameter FIFO slots and finite values");
            }
            let updated = self.runtime.set_effect_enabled(&edit.enabled)
                && self.runtime.update_mix_parameters(self.bus.project());
            debug_assert!(updated);
        } else if mix_only {
            // Shape was preflighted before CommandBus commit. This path only writes
            // track/clip mix atomics and never replays plug-in parameter queues.
            let _updated = self.runtime.update_mix_parameters(self.bus.project());
            debug_assert!(_updated);
        } else if effect_updates
            .as_ref()
            .is_some_and(|updates| self.apply_effect_updates(updates))
        {
            // The exact live plug-in targets were updated without replaying the whole chain.
        } else if effect_enabled_updates
            .as_ref()
            .is_some_and(|updates| self.runtime.set_effect_enabled(updates))
        {
            // Bypass is RT state, so toggling it keeps the processors and their tails.
        } else if !self.runtime.update_parameters(self.bus.project()) {
            // Past the commit, so the committed project is both what the live
            // processors must reach and what they are allowed to be written to.
            let failed_foreign_targets = effect_updates
                .as_deref()
                .map(|updates| self.available_foreign_parameter_targets(updates))
                .unwrap_or_default();
            if failed_foreign_targets.is_empty() {
                let publication = self.runtime.begin_publication(self.bus.project())?;
                let graph = self.compiler.compile_reusing(
                    self.bus.project(),
                    &self.media,
                    self.next_generation,
                    &self
                        .runtime
                        .publication_pool(&publication, self.bus.project()),
                )?;
                self.runtime.publish_reserved(publication, graph);
                self.next_generation = self.next_generation.saturating_add(1);
            } else {
                self.rebuild_foreign_parameter_targets(&failed_foreign_targets)?;
            }
        }
        self.log_committed_entry(result.revision());
        self.notify_revision();
        Ok(result)
    }

    fn plan_queued_parameter_edit(
        &mut self,
        batch: &Batch,
        project: &Project,
    ) -> Option<QueuedParameterEdit> {
        if !self.runtime.can_update_mix_parameters(project) {
            return None;
        }
        let mut events = Vec::new();
        let mut enabled = Vec::new();
        for command in &batch.commands {
            match command {
                Command::SetEffectParam(edit) => {
                    // Disabled CLAP processors are absent from the graph. Their
                    // new override is restored when a later enable rebuilds them.
                    if project
                        .tracks()
                        .iter()
                        .flat_map(|track| track.chain())
                        .any(|effect| {
                            effect.id() == edit.instance
                                && crate::graph::is_retained_self_clap(effect.plugin_id())
                                && !effect.enabled()
                        })
                    {
                        continue;
                    }
                    let parameter = self
                        .runtime
                        .queued_parameter_target(edit.instance, &edit.param_id)?;
                    events.push(BlockEvent {
                        sample_offset: 0,
                        event: RtEvent::SetPluginParam {
                            instance: edit.instance,
                            parameter,
                            value: edit.value,
                            write: AutomationWrite::Commit,
                        },
                    });
                }
                Command::SetEffectEnabled(edit) => enabled.push((edit.instance, edit.enabled)),
                _ => {}
            }
        }
        (self.runtime.can_set_effect_enabled(&enabled)
            && self
                .runtime
                .event_sender()
                .can_send_committed_batch(events.len()))
        .then_some(QueuedParameterEdit { events, enabled })
    }

    fn stage_live_states_for_edit(
        &self,
        bus: &mut CommandBus,
        instances: &[InstanceId],
    ) -> Result<Option<StagedEditCapture>, EngineServiceError> {
        self.stage_live_states_with_retirement(bus, instances, &[], false, false, None)
    }

    fn retiring_external_instances(
        &self,
        candidate: &Project,
        live: &[InstanceId],
    ) -> Vec<InstanceId> {
        if live.is_empty() {
            return Vec::new();
        }
        self.bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| {
                track.chain().iter().filter_map(|effect| {
                    let survives = candidate.track(track.id()).is_some_and(|next| {
                        next.chain().iter().any(|after| {
                            after.id() == effect.id()
                                && after.plugin_id() == effect.plugin_id()
                                && after.stable_slot_id() == effect.stable_slot_id()
                        })
                    });
                    (!survives && live.contains(&effect.id())).then_some(effect.id())
                })
            })
            .collect()
    }

    /// Live sandbox processors that an explicit preset load replaces while they may
    /// hold unsaved opaque vendor state.
    ///
    /// The vendor editor can change state that no project command recorded. Such a
    /// processor is captured like a retiring one, so saved A -> unsaved B -> load C
    /// -> Undo returns to B rather than A, or asks for confirmation when B cannot be
    /// captured. A missing restore receipt is not itself evidence of user edits.
    /// Hosted CLAP chains are captured through `required` instead.
    fn preset_replaced_external_instances(
        &self,
        preset_reloads: &[InstanceId],
        live: &[InstanceId],
    ) -> Vec<InstanceId> {
        let mut replaced = Vec::new();
        for &instance in preset_reloads {
            if replaced.contains(&instance) || !live.contains(&instance) {
                continue;
            }
            let Some(editor) = self.runtime.native_plugin_editor(instance) else {
                continue;
            };
            if editor.chain.may_have_vendor_edits() {
                replaced.push(instance);
            }
        }
        replaced
    }

    fn stage_history_move_capture(
        &self,
        base: &mut CommandBus,
        candidate: &Project,
        rebuild_clap: bool,
        undo: bool,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<(Option<StagedEditCapture>, ClapRestores), EngineServiceError> {
        let mut restores = ClapRestores::new();
        let playing = self.transport().is_playing();
        let mut retiring =
            self.retiring_external_instances(candidate, &self.runtime.live_external_instances());
        // Without a trusted live baseline we need a fresh child: the old value may have
        // come from an opaque preset, not the parameter's factory default.
        // Capture the departing history endpoint before releasing its tenant.
        if self.compiler.external_clap.is_some() {
            for old in base.project().tracks().iter().flat_map(|t| t.chain()) {
                if old.plugin_id().backend == PluginBackendKind::Clap
                    && !retiring.contains(&old.id())
                    && let Some(editor) = self.runtime.native_plugin_editor(old.id())
                    && editor.chain.is_clap_child()
                    && let Some(next) = candidate
                        .tracks()
                        .iter()
                        .flat_map(|t| t.chain())
                        .find(|e| e.id() == old.id())
                    && old
                        .params()
                        .keys()
                        .any(|key| !next.params().contains_key(key))
                {
                    // Decide once before any other child can stall compilation. Both
                    // adoption passes must use this decision, never mutable health.
                    if playing
                        && old.state_ref() == next.state_ref()
                        && let Some(values) = old
                            .params()
                            .keys()
                            .filter(|key| !next.params().contains_key(*key))
                            .map(|key| {
                                let id = crate::graph::external_clap_parameter_id(key)?;
                                let value = editor.chain.clap_initial_value(
                                    next.state_ref().map(|s| s.hash.as_str()),
                                    id,
                                )?;
                                Some((id, value))
                            })
                            .collect::<Option<HashMap<_, _>>>()
                    {
                        restores.insert(
                            old.id(),
                            ClapRestore {
                                chain: editor.chain.clone(),
                                values,
                                lanes: HashSet::new(),
                            },
                        );
                        continue;
                    }
                    retiring.push(old.id());
                }
            }
        }
        let mut required = if rebuild_clap {
            self.live_clap_instances()
        } else {
            Vec::new()
        };
        for instance in &retiring {
            if !required.contains(instance) {
                required.push(*instance);
            }
        }
        let capture = self.stage_live_states_with_retirement(
            base,
            &required,
            &retiring,
            policy.allow_destructive(),
            confirmed,
            Some(undo),
        )?;
        Ok((capture, restores))
    }

    // Retain the committed endpoint rather than asking a tenant to serialize the
    // last automation point. Never reinterpret a failed capture as success.
    fn committed_lane_targets(&self, ids: &[InstanceId]) -> Vec<InstanceId> {
        ids.iter()
            .copied()
            .filter(|id| {
                self.runtime
                    .native_plugin_editor(*id)
                    .is_some_and(|editor| {
                        editor.chain.pending_clap_lanes_only()
                            && self.runtime.capture_controls_ready_for(*id)
                            && editor.chain.editor_capture_token().is_some()
                    })
            })
            .collect()
    }

    fn stage_live_states_with_retirement(
        &self,
        bus: &mut CommandBus,
        instances: &[InstanceId],
        retiring: &[InstanceId],
        allow_destructive: bool,
        confirmed: bool,
        departure_is_undo: Option<bool>,
    ) -> Result<Option<StagedEditCapture>, EngineServiceError> {
        // The self-CLAP profile has no native editor or direct parameter path;
        // its validated project is the authoritative program. Callers validate
        // candidate changes before reaching this edit-preparation helper.
        if instances.is_empty() || self.compiler.is_semantic_self_clap_profile() {
            return Ok(None);
        }
        let skipped = if self.compiler.external_clap.is_some()
            && instances.iter().any(|id| {
                self.runtime
                    .native_plugin_editor(*id)
                    .is_some_and(|e| e.chain.is_clap_child())
            }) {
            self.runtime
                .begin_plugin_control_capture()
                .map(|_guard| self.committed_lane_targets(instances))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let keep = |ids: &[InstanceId]| {
            ids.iter()
                .copied()
                .filter(|id| !skipped.contains(id))
                .collect::<Vec<_>>()
        };
        let instances = &keep(instances)[..];
        let retiring = &keep(retiring)[..];
        if instances.is_empty() {
            return Ok(None);
        }
        let approve_loss = |unavailable: &[InstanceId]| -> Result<(), EngineServiceError> {
            if !confirmed {
                Err(self.capture_confirmation_required(unavailable))
            } else if !allow_destructive {
                Err(CommandError::DestructiveNotAllowed.into())
            } else {
                Ok(())
            }
        };
        let capture_unavailable = || {
            if !retiring.is_empty() {
                approve_loss(retiring)?;
                if instances.iter().all(|id| retiring.contains(id)) {
                    return Ok(None);
                }
            }
            Err(EngineServiceError::PluginStateCaptureRequired)
        };
        let Some(project_dir) = self.compiler.project_dir() else {
            return capture_unavailable();
        };
        let deadline =
            (!retiring.is_empty()).then(|| Instant::now() + RETIRING_PLUGIN_CAPTURE_BUDGET);
        let Some((guard, control_guard, mut captured)) = self
            .runtime
            .capture_plugin_states_for_edit(bus.project(), retiring, instances, deadline)
        else {
            return capture_unavailable();
        };
        // The adapter may advertise a successful but empty state (no state extension).
        // That is not a snapshot capable of restoring an outgoing processor.
        captured
            .states
            .retain(|(id, bytes)| !retiring.contains(id) || !bytes.is_empty());
        let mut blobs = HashMap::new();
        let base_revision = bus.revision();
        let projection = if retiring.is_empty() {
            CaptureProjection::Live
        } else {
            CaptureProjection::Retiring {
                instances: retiring,
                undo: departure_is_undo,
                deadline,
                blobs: &mut blobs,
            }
        };
        let (failed, commit, _) = Self::stage_captured_plugin_states(
            project_dir,
            &captured,
            bus,
            projection,
            None,
            false,
            None,
        )?;
        let unavailable = retiring
            .iter()
            .copied()
            .filter(|id| failed.contains(id))
            .collect::<Vec<_>>();
        if !unavailable.is_empty() {
            approve_loss(&unavailable)?;
        }
        // Only surviving children can use the same explicit values as a reopen.
        // capture_states checked the child's token and health under both guards.
        let can_recreate = |id: &InstanceId| {
            captured.no_clap_state.contains(id)
                && clap_edit_effect(bus.project(), *id).is_some_and(|e| e.state_ref().is_none())
                && self
                    .runtime
                    .native_plugin_editor(*id)
                    .is_some_and(|editor| editor.chain.clap_edits_delivered())
        };
        if instances
            .iter()
            .any(|id| !retiring.contains(id) && failed.contains(id) && !can_recreate(id))
        {
            // A confirmation to remove a processor must not sacrifice surviving processors.
            return Err(EngineServiceError::PluginStateCaptureRequired);
        }
        // Approved fallback may discard an unavailable outgoing state, but only
        // successfully captured boundaries should be fenced or acknowledged.
        captured
            .sandbox_boundaries
            .retain(|boundary| !failed.contains(&boundary.instance));
        Ok(Some(StagedEditCapture {
            _guard: guard,
            control_guard,
            captured,
            commit,
            retirement: (!retiring.is_empty()).then(|| RetirementCapture {
                instances: retiring
                    .iter()
                    .copied()
                    .filter(|id| !failed.contains(id))
                    .collect(),
                blobs: Arc::new(blobs),
                base_revision,
                loss_approved: confirmed && allow_destructive,
            }),
        }))
    }

    fn live_clap_instances(&self) -> Vec<InstanceId> {
        let live = self.runtime.live_external_instances();
        self.bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .filter(|effect| {
                crate::graph::is_retained_self_clap(effect.plugin_id())
                    && live.contains(&effect.id())
            })
            .map(|effect| effect.id())
            .collect()
    }

    fn capture_confirmation_required(&self, unavailable: &[InstanceId]) -> EngineServiceError {
        let label = |value: &str| {
            value
                .chars()
                .filter(|character| !character.is_control())
                .take(120)
                .collect::<String>()
        };
        let unavailable_plugins = self
            .project()
            .tracks()
            .iter()
            .flat_map(|track| {
                track
                    .chain()
                    .iter()
                    .filter(|effect| unavailable.contains(&effect.id()))
                    .map(move |effect| {
                        let plugin = effect
                            .plugin_id()
                            .id
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or_default();
                        format!("{} ({})", label(plugin), label(track.name()))
                    })
            })
            .collect();
        CommandError::ConfirmationRequired {
            kind: None,
            unavailable_plugins,
        }
        .into()
    }

    fn edit_graph_compiler<'a>(
        &'a self,
        capture: Option<&StagedEditCapture>,
    ) -> std::borrow::Cow<'a, GraphCompiler> {
        match capture.and_then(|capture| capture.retirement.as_ref()) {
            Some(retirement) if !retirement.blobs.is_empty() => std::borrow::Cow::Owned(
                self.compiler
                    .clone()
                    .with_staged_plugin_states(Arc::clone(&retirement.blobs)),
            ),
            _ => std::borrow::Cow::Borrowed(&self.compiler),
        }
    }

    fn seal_retirement_capture(
        &self,
        capture: Option<&StagedEditCapture>,
        graph: Option<&CompiledGraph>,
    ) -> Result<(), EngineServiceError> {
        let Some(capture) = capture else {
            return Ok(());
        };
        let Some(retirement) = &capture.retirement else {
            return Ok(());
        };
        #[cfg(all(test, target_os = "macos"))]
        plugin_state_transaction_tests::before_retirement_publication_for_test();
        let verify = || -> Result<(), EngineServiceError> {
            if retirement.loss_approved {
                // The user already accepted that the outgoing state may not be exact.
                // Plug-ins that publish vendor state continuously (animators) would
                // otherwise refuse every approved retry.
                return Ok(());
            }
            let unavailable = capture
                .captured
                .sandbox_boundaries
                .iter()
                .filter(|boundary| {
                    retirement.instances.contains(&boundary.instance)
                        && !boundary
                            .chain
                            .retirement_capture_token_is_current(boundary.token)
                })
                .map(|boundary| boundary.instance)
                .collect::<Vec<_>>();
            if !unavailable.is_empty() {
                return Err(self.capture_confirmation_required(&unavailable));
            }
            Ok(())
        };
        let result = (|| {
            verify()?;
            if !retirement.blobs.is_empty() {
                let project_dir = self
                    .compiler
                    .project_dir()
                    .expect("capture required a project directory");
                record_capture_candidates(
                    project_dir,
                    retirement.base_revision,
                    retirement.blobs.keys().cloned().collect(),
                )?;
                for bytes in retirement.blobs.values() {
                    float_persist::store_plugin_state(project_dir, bytes)?;
                }
            }
            verify()
        })();
        if result.is_err()
            && let Some(graph) = graph
        {
            self.runtime.abort_retirement_activation(graph);
        }
        result
    }

    fn commit_edit_capture(&mut self, capture: Option<&StagedEditCapture>) {
        if let Some(capture) = capture {
            self.finish_edit_capture(&capture.captured);
            if let Some(commit) = &capture.commit {
                self.log_history_entry(commit.audit_entry(), commit.revision());
            }
        }
    }

    fn finish_edit_capture(&self, captured: &crate::graph::ExternalPluginStateCapture) {
        for boundary in &captured.sandbox_boundaries {
            let hash = captured
                .states
                .iter()
                .find(|(id, _)| *id == boundary.instance)
                .map(|(_, bytes)| blake3::hash(bytes).to_hex().to_string());
            if let Some(hash) = hash
                && self
                    .bus
                    .project()
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .any(|effect| {
                        effect.id() == boundary.instance
                            && effect.state_ref().is_some_and(|state| state.hash == hash)
                    })
            {
                boundary.chain.set_reflected_state(Some(hash));
                if boundary.token.requires_authoritative_commit()
                    && !boundary.token.native_restore_pending()
                    && !boundary.incomplete()
                {
                    let _ = boundary
                        .chain
                        .acknowledge_authoritative_editor_state(boundary.token);
                }
            }
        }
    }

    fn apply_effect_updates(&mut self, updates: &[(InstanceId, String, f64)]) -> bool {
        let mut external = Vec::with_capacity(updates.len());
        for (instance, parameter, value) in updates {
            let builtin = self.bus.project().tracks().iter().find_map(|track| {
                track
                    .chain()
                    .iter()
                    .find(|effect| effect.id() == *instance)
                    .map(|effect| effect.plugin_id().backend == PluginBackendKind::BuiltIn)
            });
            match builtin {
                Some(true) => {
                    let Some(parameter) = RtPluginParameter::from_builtin_id(parameter) else {
                        return false;
                    };
                    if self
                        .runtime
                        .event_sender()
                        .send(
                            1,
                            BlockEvent {
                                sample_offset: 0,
                                event: RtEvent::SetPluginParam {
                                    instance: *instance,
                                    parameter,
                                    value: *value,
                                    write: AutomationWrite::Commit,
                                },
                            },
                        )
                        .is_err()
                    {
                        return false;
                    }
                }
                Some(false) => external.push((*instance, parameter.clone(), *value)),
                None => return false,
            }
        }
        self.runtime.update_effect_parameters(&external)
    }

    fn apply_committed_foreign_parameter_updates(
        &mut self,
        updates: &[(InstanceId, String, f64)],
    ) -> Result<(), EngineServiceError> {
        #[cfg(test)]
        FOREIGN_WRITES.set(FOREIGN_WRITES.get() + updates.len());
        let available_targets = self.available_foreign_parameter_targets(updates);
        let updates = updates
            .iter()
            .filter(|(instance, _, _)| available_targets.contains(instance))
            .cloned()
            .collect::<Vec<_>>();
        if !updates.is_empty() && !self.runtime.update_effect_parameters(&updates) {
            self.rebuild_foreign_parameter_targets(&available_targets)?;
        }
        Ok(())
    }

    fn available_foreign_parameter_targets(
        &self,
        updates: &[(InstanceId, String, f64)],
    ) -> Vec<InstanceId> {
        let mut targets = updates
            .iter()
            .filter_map(|(instance, _, _)| {
                self.runtime
                    .native_plugin_editor(*instance)
                    .map(|_| *instance)
            })
            .collect::<Vec<_>>();
        targets.sort_unstable_by_key(|instance| instance.as_uuid());
        targets.dedup();
        targets
    }

    fn rebuild_foreign_parameter_targets(
        &mut self,
        instances: &[InstanceId],
    ) -> Result<(), EngineServiceError> {
        if self.compiler.is_semantic_self_clap_profile() {
            return Err(EngineServiceError::PluginStateCaptureRequired);
        }
        let mut candidate = self.bus.clone();
        let capture =
            self.stage_live_states_for_edit(&mut candidate, &self.live_clap_instances())?;
        let publication = self.runtime.begin_publication(candidate.project())?;
        let pool = self
            .runtime
            .publication_pool(&publication, candidate.project())
            .without_foreign_instances(instances.iter().copied());
        let graph = self.compiler.compile_reusing(
            candidate.project(),
            &self.media,
            self.next_generation,
            &pool,
        )?;
        let project = candidate.project().clone();
        Self::register_graph_instruments(&mut candidate, &project, &graph);
        self.bus = candidate;
        self.commit_edit_capture(capture.as_ref());
        self.runtime.publish_reserved(publication, graph);
        self.next_generation = self.next_generation.saturating_add(1);
        if capture
            .as_ref()
            .is_some_and(|capture| capture.commit.is_some())
        {
            self.notify_revision();
        }
        Ok(())
    }

    /// Re-plans PDC after a Music plug-in's latency moved since compilation.
    ///
    /// Legacy updates its delay plan in place when plug-in health is polled.
    /// Music's prepared semantic plan is immutable (and the shared staged
    /// renderer isolates a stage whose latency differs from its plan), so the
    /// unchanged project is recompiled reusing every live instance and published
    /// at the next callback boundary. No project state, history or capture is
    /// written. Returns whether a re-planned graph was published; `false` with a
    /// latency still pending means a shared helper was busy, so call it again.
    pub fn replan_music_latency_if_needed(&mut self) -> Result<bool, EngineServiceError> {
        if !self.compiler.is_music_making_profile()
            || !self
                .runtime
                .plugin_health()
                .iter()
                .any(|health| health.latency_replan_required)
        {
            return Ok(false);
        }
        let project = self.bus.project().clone();
        let publication = self.runtime.begin_publication(&project)?;
        let pool = self.runtime.publication_pool(&publication, &project);
        let graph =
            self.compiler
                .compile_reusing(&project, &self.media, self.next_generation, &pool)?;
        if self.compiler.external_clap.is_some()
            && let Some(error) = graph.last_pdc_failure()
        {
            return Err(EngineServiceError::Graph(error));
        }
        // A helper that is still resetting after a seek or stop never answers the
        // block it dropped. Publishing now would wait for it in silence; the next
        // turn finds it idle.
        let Ok(_activation_guard) = self.runtime.prepare_graph_activation_within(
            &graph,
            None,
            crate::runtime::RETRYABLE_ACTIVATION_WAIT,
        ) else {
            return Ok(false);
        };
        Self::register_graph_instruments(&mut self.bus, &project, &graph);
        self.runtime.publish_reserved(publication, graph);
        self.next_generation = self.next_generation.saturating_add(1);
        Ok(true)
    }

    /// Writes a live compiled-graph target without CommandBus or project-state mutation.
    pub fn preview_track_param(&self, track: TrackId, value: &TrackParam) -> bool {
        if self.strict_supported_profile
            && (!self.compiler.is_music_making_profile()
                || !matches!(value, TrackParam::Volume(_) | TrackParam::Pan(_)))
        {
            return false;
        }
        if let TrackParam::Volume(volume) = value
            && !float_core::is_track_gain_db_valid(volume.get())
        {
            let authoritative = self
                .bus
                .project()
                .tracks()
                .iter()
                .find(|candidate| candidate.id() == track)
                .map(|candidate| candidate.volume().get());
            return authoritative == Some(volume.get())
                && volume.get().is_finite()
                && self.runtime.restore_track_param(track, value);
        }
        self.runtime.preview_track_param(track, value)
    }

    /// Validates and compiles a proposal without committing project state.
    pub fn propose_batch(
        &mut self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<Draft, EngineServiceError> {
        if context.mode() != ApplyMode::Propose {
            return Err(EngineServiceError::ExecuteContextRequired);
        }
        let batch = self.freeze_lanes(batch, &context)?;
        // Same condition as `apply_batch_inner`: a dry run must not pass what execution refuses.
        if !self.compiler.is_semantic_self_clap_profile() {
            refuse_unhosted_clap_insertion(&self.compiler, &batch)?;
        }
        Self::register_catalog_instruments(&self.compiler, &mut self.bus, Some(&batch));
        let ApplyBatchResult::Proposed(draft) = self.bus.apply_batch(batch.clone(), context)?
        else {
            unreachable!("propose context must return a draft");
        };
        self.compiler
            .validate_self_clap_rebuild(self.bus.project(), draft.project())?;
        let pool = self
            .runtime
            .builtin_processor_pool(self.bus.project())
            .without_builtins()
            .proposing_clap_updates();
        let rebuild = self.plan_lane_releases(
            self.bus.project(),
            draft.project(),
            &mut ClapRestores::new(),
        );
        let graph = self.compile_clap_edit(&self.compiler, draft.project(), pool, &rebuild)?;
        self.validate_external_edits(draft.project(), Some(&graph), &batch.commands)?;
        Self::register_graph_instruments(&mut self.bus, draft.project(), &graph);
        self.bus.validate_draft_instruments(&draft)?;
        Ok(draft)
    }

    /// Recompiles the graph, capturing hosted live state without adding user Undo entries.
    ///
    /// With no instance selected, retries only unavailable or unhealthy processors.
    /// Healthy sandbox processors are adopted into the replacement graph.
    pub fn reinstantiate_plugins(&mut self) -> Result<ProjectRevision, EngineServiceError> {
        self.reinstantiate_plugin(None)
    }

    /// Recreates one selected plug-in, or only unhealthy plug-ins when `instance` is `None`.
    ///
    /// Fails without any change while another live plug-in cannot be handed over:
    /// [`EngineServiceError::GraphActivationNotAdmissible`] is worth retrying, for
    /// example one callback after a seek or stop.
    pub fn reinstantiate_plugin(
        &mut self,
        instance: Option<InstanceId>,
    ) -> Result<ProjectRevision, EngineServiceError> {
        if self.compiler.is_semantic_self_clap_profile() {
            return Err(EngineServiceError::PluginStateCaptureRequired);
        }
        // Export may hold this mutex while rendering a long project. Refuse before
        // compiling or publishing so a UI retry never stalls the Service thread.
        let mut offline_cache = match self.offline_graph.try_lock() {
            Ok(cache) => cache,
            Err(std::sync::TryLockError::WouldBlock) => {
                return Err(EngineServiceError::OfflineRenderBusy);
            }
            Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        };
        // An explicit retry starts refused sandbox children again; ordinary
        // edits do not (see `GraphCompiler::retry_foreign_starts`).
        self.compiler
            .retry_foreign_starts(instance.as_ref().map(std::slice::from_ref));
        let retry_instances = if let Some(instance) = instance {
            vec![instance]
        } else {
            self.runtime
                .plugin_health()
                .into_iter()
                .filter(|health| health.health != float_plugin_sandbox::PluginHealth::Available)
                .map(|health| health.instance_id)
                .collect()
        };
        let mut candidate = self.bus.clone();
        let required = self.live_clap_instances();
        let mut recovering_unknown = false;
        let capture = if let Some(selected) = instance.filter(|_| !required.is_empty()) {
            let (guard, control_guard, captured, recover_unknown) = self
                .runtime
                .capture_plugin_states_for_reinstantiate(self.project(), &required, selected)
                .ok_or(EngineServiceError::PluginStateCaptureRequired)?;
            recovering_unknown = recover_unknown;
            // The old reference remains a recovery input, never a fresh capture receipt.
            if recover_unknown
                && !candidate
                    .project()
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .any(|effect| effect.id() == selected && effect.state_ref().is_some())
            {
                return Err(EngineServiceError::PluginStateCaptureRequired);
            }
            let commit = if required.is_empty() {
                None
            } else {
                let project_dir = self
                    .compiler
                    .project_dir()
                    .ok_or(EngineServiceError::PluginStateCaptureRequired)?;
                let (failed, commit, _) = Self::stage_captured_plugin_states(
                    project_dir,
                    &captured,
                    &mut candidate,
                    CaptureProjection::Live,
                    None,
                    false,
                    None,
                )?;
                if required
                    .iter()
                    .any(|id| !(recover_unknown && *id == selected) && failed.contains(id))
                {
                    return Err(EngineServiceError::PluginStateCaptureRequired);
                }
                commit
            };
            Some(StagedEditCapture {
                _guard: guard,
                control_guard,
                captured,
                commit,
                retirement: None,
            })
        } else {
            self.stage_live_states_for_edit(&mut candidate, &required)?
        };
        let publication = self.runtime.begin_publication(candidate.project())?;
        let pool = self
            .runtime
            .publication_pool(&publication, candidate.project())
            .without_foreign_instances(retry_instances);
        let graph = self.compiler.compile_reusing(
            candidate.project(),
            &self.media,
            self.next_generation,
            &pool,
        )?;
        // CLAP load failures can compile to an empty chain with warnings. A recovery
        // succeeds only if the selected member and every live sibling were rebuilt.
        // Inline hosted chains are graph-owned; compile_reusing cannot adopt them.
        if recovering_unknown
            && (instance.is_none_or(|selected| !graph.has_hosted_clap_instance(selected))
                || required
                    .iter()
                    .any(|id| !graph.live_external_instances().contains(id))
                || graph.warnings().iter().any(|warning| {
                    required.contains(&warning.instance_id)
                        && matches!(
                            warning.code,
                            "plugin_state_load_failed"
                                | "plugin_instantiate_failed"
                                | "plugin_parameter_invalid"
                        )
                }))
        {
            return Err(EngineServiceError::PluginStateCaptureRequired);
        }
        // Never extend a callback freeze already held for state capture.
        if capture.is_none() {
            self.runtime.await_reinstantiate_reset(&graph);
        }
        // As for an edit, never publish what the callback could only wait for: the
        // refused caller keeps the old graph playing and may retry.
        let _activation_guard = self.runtime.prepare_graph_activation_within(
            &graph,
            capture.as_ref().map(|capture| &capture.control_guard),
            crate::runtime::RETRYABLE_ACTIVATION_WAIT,
        )?;
        let project = candidate.project().clone();
        Self::register_graph_instruments(&mut candidate, &project, &graph);
        *offline_cache = None;
        drop(offline_cache);
        self.bus = candidate;
        self.commit_edit_capture(capture.as_ref());
        self.runtime.publish_reserved(publication, graph);
        self.next_generation = self.next_generation.saturating_add(1);
        if capture
            .as_ref()
            .is_some_and(|capture| capture.commit.is_some())
        {
            self.notify_revision();
        }
        Ok(self.bus.revision())
    }

    /// Resamples the project and updates the compiler/runtime to a new sample rate.
    pub fn update_sample_rate(
        &mut self,
        sample_rate: u32,
    ) -> Result<ProjectRevision, EngineServiceError> {
        // Validate conversion before vendor capture or persistent side effects.
        let resampled = self.bus.project().resample(sample_rate)?;
        self.compiler
            .validate_self_clap_rebuild(self.bus.project(), &resampled)?;
        if self.compiler.is_semantic_self_clap_profile() {
            // Even an unchanged rate must not compile a fresh hosted processor.
            return Ok(self.bus.revision());
        }
        let mut candidate = self.bus.clone();
        let capture = self
            .stage_live_states_for_edit(&mut candidate, &self.runtime.live_external_instances())?;
        let draft_project = candidate.project().resample(sample_rate)?;
        let mut draft_media = PlaybackMedia::with_capacity(self.media.len());
        for (media_id, buffer) in &self.media {
            let samples = if buffer.sample_rate() == sample_rate {
                buffer.samples().to_vec()
            } else {
                float_media::resample_interleaved(
                    buffer.samples(),
                    buffer.channels(),
                    buffer.sample_rate(),
                    sample_rate,
                )?
            };
            let buffer = float_media::MediaBuffer::new(
                std::sync::Arc::<[f32]>::from(samples),
                buffer.channels(),
                sample_rate,
            )?;
            draft_media.insert(*media_id, buffer);
        }
        let graph = self
            .compiler
            .compile(&draft_project, &draft_media, self.next_generation)?;
        // Persist only after every converted buffer and the replacement graph are ready.
        // Proxies are rate-scoped, and atomic replacement keeps existing mmap readers on the
        // complete old inode instead of truncating a file they may still be consuming.
        // Reserve first so a publication conflict leaves no persisted side effect.
        let publication = self.runtime.begin_publication(candidate.project())?;
        if let Some(project_dir) = &self.history_log_dir {
            for (media_id, buffer) in &draft_media {
                if let Some(asset) = draft_project.media_asset(*media_id) {
                    float_media::write_f32_wave_atomic(
                        &project_dir.join(asset.proxy_ref()),
                        buffer.samples(),
                        buffer.channels(),
                        sample_rate,
                    )?;
                }
            }
        }
        candidate.resample(sample_rate)?;
        self.bus = candidate;
        self.commit_edit_capture(capture.as_ref());
        self.media = draft_media;
        self.peaks = self
            .media
            .iter()
            .map(|(media_id, buffer)| (*media_id, float_media::PeakPyramid::build(buffer)))
            .collect();
        self.runtime.publish_reserved(publication, graph);
        self.next_generation = self.next_generation.saturating_add(1);
        let revision = self.bus.revision();
        for subscriber in &self.revision_subscribers {
            let _ = subscriber.send(revision);
        }
        Ok(revision)
    }

    /// Renders a project snapshot through the same compiler and graph execution code as RT.
    pub fn render_project(
        &self,
        project: &Project,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceError> {
        self.render_project_target(project, start_sample, end_sample, None)
    }

    /// Renders a project snapshot, optionally selecting a routed track output as the master sum.
    pub fn render_project_target(
        &self,
        project: &Project,
        start_sample: u64,
        end_sample: u64,
        master_sum_target: Option<TrackId>,
    ) -> Result<OfflineRender, EngineServiceError> {
        render_project_snapshot(
            &self.offline_graph,
            &self.compiler,
            project,
            &self.media,
            self.next_generation,
            start_sample,
            end_sample,
            master_sum_target,
        )
    }

    /// Renders the current committed state.
    pub fn render_current(
        &self,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceError> {
        self.render_project(self.bus.project(), start_sample, end_sample)
    }
    /// Runs mixed-down or stemmed audio export as an asynchronous background thread job.
    pub fn export_audio(
        &mut self,
        config: ExportConfig,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceError> {
        self.export_audio_with_strict_policy(config, None, progress_callback)
    }

    /// Runs an export that rejects readiness uncertainty and all detected degradation.
    ///
    /// The optional text records an explicit override for readiness uncertainty. It does not
    /// permit missing resources, processing failures, or other degraded output.
    pub fn export_audio_strict(
        &mut self,
        config: ExportConfig,
        readiness_override_evidence: Option<String>,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceError> {
        if readiness_override_evidence
            .as_deref()
            .is_some_and(|evidence| evidence.trim().is_empty())
        {
            return Err(EngineServiceError::RenderContract(
                crate::recording::RenderError::Degraded("empty readiness override evidence"),
            ));
        }
        self.export_audio_with_strict_policy(
            config,
            Some(readiness_override_evidence),
            progress_callback,
        )
    }

    fn export_audio_with_strict_policy(
        &mut self,
        config: ExportConfig,
        strict_override: Option<Option<String>>,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceError> {
        self.runtime.transport().stop();
        let excluded = self.export_clap_instances();
        if self
            .runtime
            .live_external_instances()
            .iter()
            .any(|id| !excluded.contains(id))
        {
            let control_guard = self
                .runtime
                .begin_plugin_control_capture()
                .ok_or(EngineServiceError::PluginCaptureBusy)?;
            let captured = self.runtime.capture_except_guarded(
                self.bus.project(),
                Some(&control_guard),
                &excluded,
            );
            self.adopt_export_capture(&captured)?;
        }
        self.export_audio_from_captured_snapshot(config, strict_override, progress_callback)
    }

    // Export uses the committed project, not transient live values left by
    // removed automation lanes (ADR-0143, #185).
    fn export_clap_instances(&self) -> Vec<InstanceId> {
        export_clap_instances(&self.compiler, self.bus.project())
    }

    fn adopt_export_capture(
        &mut self,
        captured: &crate::graph::ExternalPluginStateCapture,
    ) -> Result<(), EngineServiceError> {
        if !captured.failed_instances.is_empty() {
            return Err(EngineServiceError::ExportPluginStateCaptureFailed(
                captured.failed_instances.clone(),
            ));
        }
        let project_dir = self
            .compiler
            .project_dir()
            .ok_or(EngineServiceError::PluginStateCaptureRequired)?
            .to_path_buf();
        let failed = self.persist_capture(
            &project_dir,
            captured,
            None,
            CaptureProjection::CommittedClap(&self.export_clap_instances()),
        )?;
        if !failed.is_empty() {
            return Err(EngineServiceError::ExportPluginStateCaptureFailed(failed));
        }
        Ok(())
    }

    fn export_audio_from_captured_snapshot(
        &mut self,
        mut config: ExportConfig,
        strict_override: Option<Option<String>>,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceError> {
        self.runtime.transport().stop();

        config.output_path = normalized_absolute_output(&config.output_path)
            .map_err(EngineServiceError::ExportPublication)?;

        let project = self.bus.project().clone();
        if config.is_stem {
            validate_export_file_count(
                project
                    .tracks()
                    .iter()
                    .filter(|track| {
                        matches!(
                            track.kind(),
                            float_core::TrackKind::Audio
                                | float_core::TrackKind::Midi
                                | float_core::TrackKind::Bus
                        )
                    })
                    .count(),
            )?;
        }
        let media = self.media.clone();
        let mut compiler = self.compiler.clone();
        let next_generation = self.next_generation;
        let export_active = Arc::clone(&self.export_active);
        let export_cancel = Arc::clone(&self.export_cancel);
        compiler.set_offline_cancellation(Arc::clone(&export_cancel));
        let offline_graph = Arc::clone(&self.offline_graph);
        let strict_override = strict_override.clone();

        let start_sample;
        let mut end_sample;

        if config.range_kind == "loop" {
            start_sample = self.runtime.transport().loop_start();
            end_sample = self.runtime.transport().loop_end();
            if end_sample <= start_sample {
                return Err(GraphCompileError::InvalidTimelineRange.into());
            }
        } else {
            let mut max_end_sample = 0;
            for track in project.tracks() {
                for clip in track.clips() {
                    let start = clip
                        .placement
                        .resolve_to_sample(project.meta().tempo_map())
                        .get();
                    let len = crate::graph::resolve_extent_samples(
                        clip.placement,
                        clip.extent,
                        project.meta().tempo_map(),
                    )? as i64;
                    let end = start.saturating_add(len);
                    if end > max_end_sample {
                        max_end_sample = end;
                    }
                }
            }
            start_sample = 0;
            end_sample = if max_end_sample > 0 {
                max_end_sample as u64
            } else {
                480_000
            };
        }
        let selected_end_sample = end_sample;
        let tail_frames = (f64::from(config.tail_seconds.clamp(0.0, 120.0))
            * f64::from(project.meta().sample_rate()))
        .round() as u64;
        end_sample = end_sample.saturating_add(tail_frames);

        let history_log_dir = self.history_log_dir.clone();
        let revision = self.bus.revision();
        let job_id = uuid::Uuid::new_v4().to_string();
        let manifest_dir = prepare_export_manifest_dir(
            self.export_manifest_dir
                .as_deref()
                .unwrap_or(&default_export_manifest_dir()),
        )
        .map_err(EngineServiceError::ExportPublication)?;
        let manifest_path = export_manifest_path(&manifest_dir, &job_id);
        ensure_manifest_destination_available(&manifest_path)
            .map_err(EngineServiceError::ExportPublication)?;
        let initial_artifact = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id: job_id.clone(),
            project_id: project.meta().project_id(),
            project_sample_rate_hz: project.meta().sample_rate(),
            output_sample_rate_hz: config.target_hz,
            bits_per_sample: config.bits_per_sample,
            output_path: config.output_path.clone(),
            render_revision: revision.get(),
            selected_start_sample: start_sample,
            selected_end_sample,
            rendered_end_sample: end_sample,
            tail_samples: end_sample.saturating_sub(selected_end_sample),
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            readiness_notes: Vec::new(),
            scope: if config.is_stem {
                ExportSignalScope::TrackStems
            } else {
                ExportSignalScope::ProjectMix
            },
            files: Vec::new(),
            manifest_path: None,
            durable: false,
        };
        let entry_id = self
            .bus
            .history()
            .last()
            .map(|e| e.id().get() + 1)
            .unwrap_or(0);

        self.export_active
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| EngineServiceError::ExportAlreadyActive)?;
        self.export_cancel.store(false, Ordering::Release);

        thread::spawn(move || {
            let progress_sink = Mutex::new(progress_callback);
            let progress_callback = |progress| {
                let callback = progress_sink
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                callback(progress);
            };
            let mut publication =
                match StemExportPublication::new_for_recovery_id(&config.output_path, &job_id) {
                    Ok(publication) => publication,
                    Err(error) => {
                        export_active.store(false, Ordering::Release);
                        progress_callback(ExportProgress {
                            progress: 1.0,
                            current_track: None,
                            error: Some(EngineServiceError::ExportPublication(error).to_string()),
                            done: true,
                            warnings: Vec::new(),
                            readiness_notes: Vec::new(),
                            degraded: false,
                            artifact: Some(initial_artifact),
                        });
                        return;
                    }
                };
            let result = (|| -> Result<ExportProgress, EngineServiceError> {
                let mut peak_active_workers = 1;
                let mut export_warnings = Vec::new();
                let mut export_readiness_notes = Vec::new();
                let mut rendered_project_frames = 0_u64;
                let mut written_output_frames = 0_u64;
                let mut plugin_underruns = 0_u64;
                let mut strict_audit = None;
                let mut postoutput_non_finite_samples = 0_u64;
                let mut output_files: Vec<(PathBuf, PathBuf, Option<TrackId>)> = Vec::new();
                let progress_with_job = |mut progress: ExportProgress| {
                    progress.artifact = Some(initial_artifact.clone());
                    progress_callback(progress);
                };
                if config.is_stem {
                    let tracks_to_export = project
                        .tracks()
                        .iter()
                        .filter(|t| {
                            matches!(
                                t.kind(),
                                float_core::TrackKind::Audio
                                    | float_core::TrackKind::Midi
                                    | float_core::TrackKind::Bus
                            )
                        })
                        .collect::<Vec<_>>();

                    let total_tracks = tracks_to_export.len();
                    let mut jobs = Vec::with_capacity(total_tracks);
                    for (track_idx, track) in tracks_to_export.iter().enumerate() {
                        let track_name = track.name();
                        let track_id = track.id();

                        let sanitized_track = track_name
                            .chars()
                            .map(|c| {
                                if c.is_alphanumeric() || c == '_' || c == '-' {
                                    c
                                } else {
                                    '_'
                                }
                            })
                            .collect::<String>();

                        let project_name = config
                            .output_path
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            .unwrap_or("project");

                        let extension = config
                            .output_path
                            .extension()
                            .and_then(|value| value.to_str())
                            .unwrap_or("wav");
                        let filename = format!(
                            "{}_{}_{}.{}",
                            project_name, sanitized_track, track_idx, extension
                        );
                        let final_track_path = config.output_path.with_file_name(filename);
                        let track_output_path = publication.stage(final_track_path);
                        let destination = publication.files.last().unwrap().destination.clone();
                        output_files.push((track_output_path.clone(), destination, Some(track_id)));

                        jobs.push((track_id, track_output_path, track_name.to_owned()));
                    }
                    let completed = Mutex::new(0);
                    let (results, active_workers) = offline_batch::ordered_map(
                        &jobs,
                        offline_batch::worker_limit(total_tracks),
                        &export_cancel,
                        |_, (track_id, track_output_path, track_name)| {
                            // Isolate only admitted work: queue descriptors are small, so
                            // at most two isolated rendering jobs exist regardless of stem count.
                            let track = project
                                .track(*track_id)
                                .expect("captured stem track exists");
                            let (solo_project, master_sum_target) =
                                stem_render_project(&project, track);
                            // A fresh session per item, including foreign children. Sharing a
                            // cached graph/pool here would share mutable plug-in state.
                            let cache = Mutex::new(None);
                            let result = render_export_graph(
                                &cache,
                                &compiler,
                                &solo_project,
                                &media,
                                next_generation,
                                export_render_request(
                                    start_sample,
                                    selected_end_sample,
                                    tail_frames,
                                )?,
                                &config,
                                track_output_path,
                                0.0,
                                1.0,
                                Some(track_name),
                                master_sum_target,
                                &|_| {},
                                &export_cancel,
                            )?;
                            let mut done = completed
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            *done += 1;
                            progress_with_job(ExportProgress {
                                progress: *done as f32 / total_tracks as f32,
                                current_track: Some(track_name.clone()),
                                error: None,
                                done: false,
                                warnings: Vec::new(),
                                readiness_notes: Vec::new(),
                                degraded: false,
                                artifact: None,
                            });
                            Ok(result)
                        },
                    )
                    .map_err(|error| match error {
                        offline_batch::BatchError::Failed(error) => error,
                        offline_batch::BatchError::Cancelled => EngineServiceError::ExportCancelled,
                        offline_batch::BatchError::WorkerUnavailable => {
                            EngineServiceError::OfflineRenderWorkerUnavailable
                        }
                    })?;
                    peak_active_workers = active_workers;
                    for render_result in results {
                        export_warnings.extend(render_result.warnings);
                        export_readiness_notes.extend(render_result.readiness_notes);
                        rendered_project_frames = rendered_project_frames
                            .checked_add(render_result.rendered_frames)
                            .ok_or(EngineServiceError::RenderContract(
                                crate::recording::RenderError::ArithmeticOverflow,
                            ))?;
                        written_output_frames = written_output_frames
                            .checked_add(render_result.written_frames)
                            .ok_or(EngineServiceError::RenderContract(
                                crate::recording::RenderError::ArithmeticOverflow,
                            ))?;
                        plugin_underruns = plugin_underruns
                            .checked_add(render_result.plugin_underruns)
                            .ok_or(EngineServiceError::RenderContract(
                                crate::recording::RenderError::ArithmeticOverflow,
                            ))?;
                    }
                    if export_cancel.load(Ordering::Acquire) {
                        return Err(EngineServiceError::ExportCancelled);
                    }
                } else {
                    let staged_output = publication.stage(config.output_path.clone());
                    output_files.push((staged_output.clone(), config.output_path.clone(), None));
                    let render_result = render_export_graph(
                        &offline_graph,
                        &compiler,
                        &project,
                        &media,
                        next_generation,
                        export_render_request(start_sample, selected_end_sample, tail_frames)?,
                        &config,
                        &staged_output,
                        0.0,
                        1.0,
                        None,
                        None,
                        &progress_with_job,
                        &export_cancel,
                    )?;
                    strict_audit = render_result.render_audit.clone();
                    postoutput_non_finite_samples = render_result.postoutput_non_finite_samples;
                    export_warnings.extend(render_result.warnings);
                    export_readiness_notes.extend(render_result.readiness_notes);
                    rendered_project_frames = rendered_project_frames
                        .checked_add(render_result.rendered_frames)
                        .ok_or(EngineServiceError::RenderContract(
                            crate::recording::RenderError::ArithmeticOverflow,
                        ))?;
                    written_output_frames = written_output_frames
                        .checked_add(render_result.written_frames)
                        .ok_or(EngineServiceError::RenderContract(
                            crate::recording::RenderError::ArithmeticOverflow,
                        ))?;
                    plugin_underruns = plugin_underruns
                        .checked_add(render_result.plugin_underruns)
                        .ok_or(EngineServiceError::RenderContract(
                            crate::recording::RenderError::ArithmeticOverflow,
                        ))?;
                }

                if let Some(override_evidence) = &strict_override
                    && (!export_warnings.is_empty()
                        || (!export_readiness_notes.is_empty() && override_evidence.is_none()))
                {
                    return Err(EngineServiceError::RenderContract(
                        crate::recording::RenderError::Degraded(
                            "strict export readiness or processing warning",
                        ),
                    ));
                }

                let mut completed_artifact = initial_artifact.clone();
                completed_artifact.rendered_project_frames = rendered_project_frames;
                completed_artifact.peak_active_workers = peak_active_workers;
                export_warnings.sort();
                export_warnings.dedup();
                export_readiness_notes.sort();
                export_readiness_notes.dedup();
                completed_artifact.degraded = !export_warnings.is_empty();
                completed_artifact.warnings = export_warnings.clone();
                completed_artifact.readiness_notes = export_readiness_notes.clone();
                completed_artifact.files = output_files
                    .iter()
                    .map(|(staged, destination, track_id)| {
                        ExportArtifactFile::from_staged_file(staged, destination, *track_id)
                            .map_err(EngineServiceError::ExportPublication)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if let Some(override_evidence) = &strict_override {
                    let request =
                        export_render_request(start_sample, selected_end_sample, tail_frames)?;
                    let file = completed_artifact.files.first().ok_or(
                        EngineServiceError::RenderContract(
                            crate::recording::RenderError::Incomplete,
                        ),
                    )?;
                    completed_artifact
                        .strict_manifests
                        .push(build_strict_export_manifest(
                            &project,
                            &media,
                            revision.get(),
                            &config,
                            file,
                            StrictRenderCompletion {
                                request,
                                processed_project_frames: rendered_project_frames,
                                written_project_frames: written_output_frames,
                                readiness_notes: &completed_artifact.readiness_notes,
                                readiness_override_evidence: override_evidence.as_deref(),
                                plugin_underruns,
                                audit: strict_audit,
                                expected_generation: next_generation,
                                postoutput_non_finite_samples,
                            },
                        )?);
                }
                let mut bounded_manifest = completed_artifact.clone();
                bounded_manifest.manifest_path = Some(manifest_path.clone());
                bounded_manifest.durable = true;
                serialize_bounded_export_manifest(&bounded_manifest)
                    .map_err(map_export_manifest_error)?;
                publication.publish_for_manifest(&export_cancel)?;
                completed_artifact.manifest_path = Some(
                    persist_export_manifest(&manifest_path, &completed_artifact)
                        .map_err(map_export_manifest_error)?,
                );
                completed_artifact.durable = true;
                publication.commit();

                if let Some(project_dir) = &history_log_dir {
                    let record = float_persist::HistoryLogRecord {
                        entry_id,
                        revision: revision.get(),
                        actor: float_persist::HistoryActorLog::User,
                        label: if config.is_stem {
                            "Stem Export".to_owned()
                        } else {
                            "Audio Export".to_owned()
                        },
                        command_kinds: vec!["audio_export".to_owned()],
                        timestamp: float_core::Timestamp::new(
                            SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap()
                                .as_millis() as i64,
                        )
                        .get(),
                        undo_group: None,
                    };
                    if let Err(error) = float_persist::append_history_record(project_dir, &record) {
                        eprintln!(
                            "float-engine: history.jsonl append failed for export event: {error}"
                        );
                    }
                }

                Ok(ExportProgress {
                    progress: 1.0,
                    current_track: None,
                    error: None,
                    done: true,
                    degraded: !export_warnings.is_empty(),
                    warnings: export_warnings,
                    readiness_notes: export_readiness_notes,
                    artifact: Some(completed_artifact),
                })
            })();
            let result = result.map_err(|error| {
                let error = match error {
                    EngineServiceError::Graph(GraphCompileError::OfflineCancelled) => {
                        EngineServiceError::ExportCancelled
                    }
                    other => other,
                };
                publication.rollback_after_failure(error)
            });
            // Normal cleanup, or deliberate recovery retention, must settle
            // before a terminal callback lets callers inspect outputs or restart.
            drop(publication);
            export_active.store(false, Ordering::Release);

            match result {
                Ok(progress) => progress_callback(progress),
                Err(error) => {
                    progress_callback(ExportProgress {
                        progress: 1.0,
                        current_track: None,
                        error: Some(error.to_string()),
                        done: true,
                        warnings: Vec::new(),
                        readiness_notes: Vec::new(),
                        degraded: false,
                        artifact: Some(initial_artifact),
                    });
                }
            }
        });

        Ok(())
    }

    /// Requests cancellation of the single active streaming export.
    pub fn cancel_export(&self) -> bool {
        if !self.export_active.load(Ordering::Acquire) {
            return false;
        }
        self.export_cancel.store(true, Ordering::Release);
        true
    }

    /// Dry-runs a batch and renders its immutable draft without committing it.
    pub fn render_draft(
        &mut self,
        batch: Batch,
        context: ApplyContext,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<(Draft, OfflineRender), EngineServiceError> {
        let draft = self.propose_batch(batch, context)?;
        let render = self.render_project(draft.project(), start_sample, end_sample)?;
        Ok((draft, render))
    }

    /// Applies a batch only while the Service-owned revision matches a draft base.
    pub fn apply_batch_at_revision(
        &mut self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        if self.bus.revision() != expected_revision {
            return Err(CommandError::StaleDraft {
                base: expected_revision.get(),
                current: self.bus.revision().get(),
            }
            .into());
        }
        self.apply_batch(batch, context)
    }

    /// Imports a WAV, registers its `MediaAsset` through CommandBus, and retains its proxy.
    pub fn import_wav(
        &mut self,
        importer: &MediaImportService,
        source: impl AsRef<Path>,
        media_id: MediaId,
        context: ApplyContext,
    ) -> Result<ImportedMedia, EngineServiceError> {
        let imported = importer.import_wav(source, media_id)?;
        let pyramid = if let Some(peaks) = imported.peaks() {
            peaks.clone()
        } else {
            float_media::PeakPyramid::build_with_base(imported.buffer(), 65536)
        };
        self.media.insert(media_id, imported.buffer().clone());
        self.peaks.insert(media_id, pyramid);
        let result = self.apply_batch(
            Batch::new(
                "Import WAV",
                vec![Command::AddMediaAsset(AddMediaAsset {
                    asset: imported.asset().clone(),
                })],
            ),
            context,
        );
        if let Err(error) = result {
            self.media.remove(&media_id);
            self.peaks.remove(&media_id);
            return Err(error);
        }
        Ok(imported)
    }

    /// Registers imported playback media and commits its caller-built project batch atomically.
    pub fn apply_imported_media(
        &mut self,
        imported: ImportedMedia,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        let media_id = imported.asset().id();
        let pyramid = if let Some(peaks) = imported.peaks() {
            peaks.clone()
        } else {
            float_media::PeakPyramid::build_with_base(imported.buffer(), 65536)
        };
        self.media.insert(media_id, imported.buffer().clone());
        self.peaks.insert(media_id, pyramid);
        match self.apply_batch(batch, context) {
            Ok(result) => Ok(result),
            Err(error) => {
                self.media.remove(&media_id);
                self.peaks.remove(&media_id);
                Err(error)
            }
        }
    }

    /// Registers several imported media and commits one caller-built batch atomically.
    ///
    /// Loading a whole kit is one edit to the user, so it has to be one commit:
    /// importing each file separately would leave a half-loaded kit behind an
    /// undo. If the batch is rejected, every buffer registered here is dropped.
    pub fn apply_imported_media_many(
        &mut self,
        imported: Vec<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        let media_ids: Vec<MediaId> = imported.iter().map(|media| media.asset().id()).collect();
        for media in &imported {
            let media_id = media.asset().id();
            let pyramid = if let Some(peaks) = media.peaks() {
                peaks.clone()
            } else {
                float_media::PeakPyramid::build_with_base(media.buffer(), 65536)
            };
            self.media.insert(media_id, media.buffer().clone());
            self.peaks.insert(media_id, pyramid);
        }
        match self.apply_batch(batch, context) {
            Ok(result) => Ok(result),
            Err(error) => {
                for media_id in media_ids {
                    self.media.remove(&media_id);
                    self.peaks.remove(&media_id);
                }
                Err(error)
            }
        }
    }

    /// Registers imported media and commits one batch only at its captured revision.
    ///
    /// Stale revisions and media-ID collisions are rejected before any playback maps are
    /// changed; after preflight, rollback can safely remove only these new media entries.
    pub fn apply_imported_media_many_at_revision(
        &mut self,
        imported: Vec<ImportedMedia>,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceError> {
        let current_revision = self.bus.revision();
        if current_revision != expected_revision {
            return Err(CommandError::StaleDraft {
                base: expected_revision.get(),
                current: current_revision.get(),
            }
            .into());
        }

        let mut imported_ids = HashSet::with_capacity(imported.len());
        for media in &imported {
            let media_id = media.asset().id();
            if !imported_ids.insert(media_id)
                || self.media.contains_key(&media_id)
                || self.peaks.contains_key(&media_id)
            {
                return Err(EngineServiceError::ImportedMediaAlreadyRegistered(media_id));
            }
        }

        let media_ids: Vec<MediaId> = imported.iter().map(|media| media.asset().id()).collect();
        for media in &imported {
            let media_id = media.asset().id();
            let pyramid = media.peaks().cloned().unwrap_or_else(|| {
                float_media::PeakPyramid::build_with_base(media.buffer(), 65536)
            });
            self.media.insert(media_id, media.buffer().clone());
            self.peaks.insert(media_id, pyramid);
        }
        match self.apply_batch_at_revision(batch, expected_revision, context) {
            Ok(result) => Ok(result),
            Err(error) => {
                for media_id in media_ids {
                    self.media.remove(&media_id);
                    self.peaks.remove(&media_id);
                }
                Err(error)
            }
        }
    }

    /// Installs a peak pyramid only if it still describes the live media for `media_id`.
    ///
    /// Peak generation runs in the background and finishes long after the import that started
    /// it. By then the user may have undone the import, closed the project, or replaced the
    /// asset. Installing unconditionally publishes waveform data for media the project no
    /// longer has and fires a revision notification for a change that did not happen, so every
    /// precondition is rechecked here against current state:
    ///
    /// - the asset is still registered in the committed project,
    /// - a playback buffer is still loaded for it,
    /// - the pyramid's frame count and channel layout match that buffer.
    ///
    /// Returns `true` when the peaks were installed and `false` when the work was stale.
    pub fn install_peaks(&mut self, media_id: MediaId, peaks: float_media::PeakPyramid) -> bool {
        if self.bus.project().media_asset(media_id).is_none() {
            return false;
        }
        let Some(buffer) = self.media.get(&media_id) else {
            return false;
        };
        if !peaks.matches_buffer(buffer) {
            return false;
        }
        self.peaks.insert(media_id, peaks);
        self.notify_revision();
        true
    }

    /// Matches sandboxed plug-in transport blocks to the audio device buffer.
    ///
    /// A sandbox returns each call's audio on the next call, so a render longer
    /// than the graph's block reaches a child that has not had a callback period
    /// to process its first part. Call this whenever the device buffer size is
    /// known or changes. Live sandbox instances are adopted, so native editor
    /// state is kept; only the graph's latency FIFOs are rebuilt. Returns whether
    /// a new graph was published.
    ///
    /// Shared helpers must pass a bounded ownership barrier before publication.
    /// If they cannot, returns `PluginBlockSizeNotAdmissible` without changing
    /// the compiler, project, published graph, or previous processing quantum.
    pub fn set_plugin_block_frames(&mut self, frames: usize) -> Result<bool, EngineServiceError> {
        let compiler = self.compiler.clone().with_max_block_frames(frames);
        if compiler.max_block_frames() == self.compiler.max_block_frames() {
            return Ok(false);
        }
        let mut candidate = self.bus.clone();
        compiler.validate_self_clap_rebuild(self.bus.project(), candidate.project())?;
        let capture =
            self.stage_live_states_for_edit(&mut candidate, &self.live_clap_instances())?;
        let publication = self.runtime.begin_publication(candidate.project())?;
        let graph = compiler.compile_reusing(
            candidate.project(),
            &self.media,
            self.next_generation,
            &self
                .runtime
                .publication_pool(&publication, candidate.project()),
        )?;
        let _callback_guard = self
            .runtime
            .prepare_graph_activation(
                &graph,
                capture.as_ref().map(|capture| &capture.control_guard),
            )
            .map_err(|_| EngineServiceError::PluginBlockSizeNotAdmissible { frames })?;
        self.bus = candidate;
        self.commit_edit_capture(capture.as_ref());
        self.compiler = compiler;
        self.runtime.publish_reserved(publication, graph);
        self.next_generation = self.next_generation.saturating_add(1);
        if capture
            .as_ref()
            .is_some_and(|capture| capture.commit.is_some())
        {
            self.notify_revision();
        }
        Ok(true)
    }

    /// Applies one snapshot undo only after the candidate graph compiles.
    pub fn undo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        self.ensure_no_unsettled_native_editor_gestures()?;
        let epoch_commands = history_move_commands(&self.bus, true);
        let loop_only = !epoch_commands.is_empty()
            && epoch_commands
                .iter()
                .all(|command| matches!(command, Command::SetLoopRegion(_)));
        let mix_only = history_move_is_mix_only(&self.bus, true);
        let mut base = self.bus.clone();
        let mut candidate = base.clone();
        let mut result = candidate.undo(policy, confirmed)?;
        if commands_are_metadata_only(&epoch_commands) {
            self.bus = candidate;
            self.notify_revision();
            return Ok(result);
        }
        self.compiler
            .validate_self_clap_rebuild(self.bus.project(), candidate.project())?;
        if loop_only {
            self.compiler
                .validate_music_loop_edit(candidate.project())?;
        }
        let mix_only =
            mix_only && projects_differ_only_in_mix(self.bus.project(), candidate.project());
        // Permission/history validation above must succeed before capture has any
        // vendor or storage side effects. Rebase only on a detached CommandBus.
        let (capture, mut restores) = self.stage_history_move_capture(
            &mut base,
            candidate.project(),
            !loop_only
                && (!mix_only || !self.runtime.can_update_mix_parameters(candidate.project())),
            true,
            policy,
            confirmed,
        )?;
        if capture.is_some() {
            candidate = base.clone();
            result = candidate.undo(policy, confirmed)?;
        }
        let mut foreign_parameter_updates = if mix_only {
            Vec::new()
        } else {
            committed_foreign_parameter_updates(base.project(), candidate.project())
        };
        let rebuild = self.plan_lane_releases(base.project(), candidate.project(), &mut restores);
        let graph = if loop_only
            || (mix_only
                && !self.strict_supported_profile
                && self.runtime.can_update_mix_parameters(candidate.project()))
        {
            None
        } else {
            // Callback adoption stays reserved from processor selection through publication.
            let publication = self.runtime.begin_publication(base.project())?;
            let graph = self.compile_clap_edit(
                &self.edit_graph_compiler(capture.as_ref()),
                candidate.project(),
                self.runtime
                    .publication_pool(&publication, base.project())
                    .with_foreign_mutable_updates()
                    .live_clap_history(restores.keys().copied()),
                &rebuild,
            )?;
            Some((publication, graph))
        };
        let clap_updates = self.plan_clap_updates(
            base.project(),
            candidate.project(),
            graph.as_ref().map(|(_, graph)| graph),
            restores,
        )?;
        let activation_guard = graph
            .as_ref()
            .map(|(_, graph)| {
                self.runtime
                    .prepare_graph_activation(
                        graph,
                        capture.as_ref().map(|capture| &capture.control_guard),
                    )
                    .map_err(EngineServiceError::from)
            })
            .transpose()?;
        let graph_rebuilt = graph.is_some();
        if let Some((_, graph)) = &graph {
            rebuild.recheck_after_activation(&self.runtime, candidate.project(), graph)?;
        }
        self.seal_retirement_capture(capture.as_ref(), graph.as_ref().map(|(_, graph)| graph))?;
        self.bus = candidate;
        if let Some((publication, graph)) = graph {
            rebuild.deliver_native(&graph);
            self.runtime.publish_reserved(publication, graph);
            self.next_generation = self.next_generation.saturating_add(1);
        }
        self.commit_edit_capture(capture.as_ref());
        let _guards = self.deliver_clap_updates(clap_updates, (activation_guard, capture));
        self.plugin_editor_epochs.advance_commands(&epoch_commands);
        self.mark_capture_parameter_updates(&foreign_parameter_updates);
        if graph_rebuilt {
            foreign_parameter_updates.retain(|(id, _, _)| !rebuild.native.contains_key(id));
            self.apply_committed_foreign_parameter_updates(&foreign_parameter_updates)?;
        } else if loop_only {
            let region = self.bus.project().loop_region();
            self.runtime
                .transport()
                .set_loop(region.enabled(), region.start(), region.end());
        } else {
            debug_assert!(mix_only);
            let _updated = self.runtime.update_mix_parameters(self.bus.project());
            debug_assert!(_updated);
        }
        self.notify_revision();
        Ok(result)
    }

    /// Applies one snapshot undo only if the committed project revision still matches `expected`.
    ///
    /// The check and history move run in one serialized Service request so an approval obtained
    /// before a confirmation prompt cannot be applied to a newer history entry.
    pub fn undo_at_revision(
        &mut self,
        expected: u64,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        let current = self.bus.revision().get();
        if current != expected {
            return Err(CommandError::StaleHistoryMove { expected, current }.into());
        }
        self.undo(policy, confirmed)
    }

    /// Applies one snapshot redo only after the candidate graph compiles.
    pub fn redo(
        &mut self,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        self.ensure_no_unsettled_native_editor_gestures()?;
        let epoch_commands = history_move_commands(&self.bus, false);
        let loop_only = !epoch_commands.is_empty()
            && epoch_commands
                .iter()
                .all(|command| matches!(command, Command::SetLoopRegion(_)));
        let mix_only = history_move_is_mix_only(&self.bus, false);
        let mut base = self.bus.clone();
        let mut candidate = base.clone();
        let mut result = candidate.redo(policy, confirmed)?;
        if commands_are_metadata_only(&epoch_commands) {
            self.bus = candidate;
            self.notify_revision();
            return Ok(result);
        }
        self.compiler
            .validate_self_clap_rebuild(self.bus.project(), candidate.project())?;
        if loop_only {
            self.compiler
                .validate_music_loop_edit(candidate.project())?;
        }
        let mix_only =
            mix_only && projects_differ_only_in_mix(self.bus.project(), candidate.project());
        // Permission/history validation above must succeed before capture has any
        // vendor or storage side effects. Rebase only on a detached CommandBus.
        let (capture, mut restores) = self.stage_history_move_capture(
            &mut base,
            candidate.project(),
            !loop_only
                && (!mix_only || !self.runtime.can_update_mix_parameters(candidate.project())),
            false,
            policy,
            confirmed,
        )?;
        if capture.is_some() {
            candidate = base.clone();
            result = candidate.redo(policy, confirmed)?;
        }
        let mut foreign_parameter_updates = if mix_only {
            Vec::new()
        } else {
            committed_foreign_parameter_updates(base.project(), candidate.project())
        };
        let rebuild = self.plan_lane_releases(base.project(), candidate.project(), &mut restores);
        let graph = if loop_only
            || (mix_only
                && !self.strict_supported_profile
                && self.runtime.can_update_mix_parameters(candidate.project()))
        {
            None
        } else {
            // Callback adoption stays reserved from processor selection through publication.
            let publication = self.runtime.begin_publication(base.project())?;
            let graph = self.compile_clap_edit(
                &self.edit_graph_compiler(capture.as_ref()),
                candidate.project(),
                self.runtime
                    .publication_pool(&publication, base.project())
                    .with_foreign_mutable_updates()
                    .live_clap_history(restores.keys().copied()),
                &rebuild,
            )?;
            Some((publication, graph))
        };
        let clap_updates = self.plan_clap_updates(
            base.project(),
            candidate.project(),
            graph.as_ref().map(|(_, graph)| graph),
            restores,
        )?;
        let activation_guard = graph
            .as_ref()
            .map(|(_, graph)| {
                self.runtime
                    .prepare_graph_activation(
                        graph,
                        capture.as_ref().map(|capture| &capture.control_guard),
                    )
                    .map_err(EngineServiceError::from)
            })
            .transpose()?;
        let graph_rebuilt = graph.is_some();
        if let Some((_, graph)) = &graph {
            rebuild.recheck_after_activation(&self.runtime, candidate.project(), graph)?;
        }
        self.seal_retirement_capture(capture.as_ref(), graph.as_ref().map(|(_, graph)| graph))?;
        self.bus = candidate;
        if let Some((publication, graph)) = graph {
            rebuild.deliver_native(&graph);
            self.runtime.publish_reserved(publication, graph);
            self.next_generation = self.next_generation.saturating_add(1);
        }
        self.commit_edit_capture(capture.as_ref());
        let _guards = self.deliver_clap_updates(clap_updates, (activation_guard, capture));
        self.plugin_editor_epochs.advance_commands(&epoch_commands);
        self.mark_capture_parameter_updates(&foreign_parameter_updates);
        if graph_rebuilt {
            foreign_parameter_updates.retain(|(id, _, _)| !rebuild.native.contains_key(id));
            self.apply_committed_foreign_parameter_updates(&foreign_parameter_updates)?;
        } else if loop_only {
            let region = self.bus.project().loop_region();
            self.runtime
                .transport()
                .set_loop(region.enabled(), region.start(), region.end());
        } else {
            debug_assert!(mix_only);
            let _updated = self.runtime.update_mix_parameters(self.bus.project());
            debug_assert!(_updated);
        }
        self.notify_revision();
        Ok(result)
    }

    /// Applies one snapshot redo only if the committed project revision still matches `expected`.
    ///
    /// The check and history move run in one serialized Service request so an approval obtained
    /// before a confirmation prompt cannot be applied to a newer history entry.
    pub fn redo_at_revision(
        &mut self,
        expected: u64,
        policy: &CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceError> {
        let current = self.bus.revision().get();
        if current != expected {
            return Err(CommandError::StaleHistoryMove { expected, current }.into());
        }
        self.redo(policy, confirmed)
    }

    fn ensure_no_unsettled_native_editor_gestures(&self) -> Result<(), EngineServiceError> {
        let targets = self.runtime.sandbox_capture_targets(self.bus.project());
        if has_unsettled_editor_gesture(
            targets
                .iter()
                .map(|target| target.chain.editor_has_unsettled_events()),
        ) {
            return Err(EngineServiceError::PluginEditorGesturePending);
        }
        Ok(())
    }

    /// Adds or replaces one already loaded project-rate proxy before recompilation.
    pub fn register_playback_media(&mut self, media_id: MediaId, buffer: float_media::MediaBuffer) {
        self.peaks
            .insert(media_id, float_media::PeakPyramid::build(&buffer));
        self.media.insert(media_id, buffer);
    }

    /// Registers media together with an externally loaded peak pyramid (cache hit).
    pub fn register_playback_media_with_peaks(
        &mut self,
        media_id: MediaId,
        buffer: float_media::MediaBuffer,
        pyramid: float_media::PeakPyramid,
    ) {
        let pyramid = if pyramid.matches_buffer(&buffer) {
            pyramid
        } else {
            float_media::PeakPyramid::build(&buffer)
        };
        self.peaks.insert(media_id, pyramid);
        self.media.insert(media_id, buffer);
    }

    /// Replaces one in-memory pyramid only when it matches the registered buffer.
    pub fn install_peak_pyramid(&mut self, media_id: MediaId, pyramid: float_media::PeakPyramid) {
        if let Some(buffer) = self.media.get(&media_id) {
            self.peaks.insert(
                media_id,
                if pyramid.matches_buffer(buffer) {
                    pyramid
                } else {
                    float_media::PeakPyramid::build(buffer)
                },
            );
        }
    }

    /// Returns the in-memory peak pyramid for one media, when present.
    pub fn peak_pyramid(&self, media_id: MediaId) -> Option<&float_media::PeakPyramid> {
        self.peaks.get(&media_id)
    }

    /// Runs deferred graph reclamation from the Service thread.
    pub fn collect_retired(&mut self) {
        self.runtime.collect_retired();
    }

    /// Reports publication and callback adoption, including a deferred sandbox barrier.
    pub fn activation_status(&self) -> crate::runtime::ActivationStatus {
        self.runtime.activation_status()
    }

    /// Returns current graph publication/reclamation counters.
    pub fn runtime_metrics(&self) -> RuntimeMetrics {
        let mut metrics = self.runtime.metrics();
        let (timing, xrun_count) = self.timing_and_xruns();
        metrics.xrun_count = xrun_count;
        metrics.callback_median_ns = timing.median_ns;
        metrics.callback_p99_ns = timing.p99_ns;
        metrics.callback_worst_ns = timing.max_ns;
        metrics.callback_timing_kind = timing.kind;
        metrics
    }

    fn timing_and_xruns(&self) -> (crate::CallbackTimingSummary, u64) {
        let processing_timing = self.runtime.callback_timing();
        let backend_timing_present = self.callback_timing.sample_count > 0;
        // The RT processor times the full render callback. Backend arrivals are
        // useful for missed periods, but are not a measurement of DSP work.
        let timing = if processing_timing.sample_count > 0 || !backend_timing_present {
            processing_timing
        } else {
            self.callback_timing
        };
        let xrun_count = self
            .media
            .values()
            .map(float_media::MediaBuffer::underruns)
            .sum::<u64>()
            .saturating_add(self.runtime.worker_xrun_count())
            .saturating_add(processing_timing.xrun_count)
            .saturating_add(if backend_timing_present {
                self.callback_timing.xrun_count
            } else {
                0
            });
        (timing, xrun_count)
    }

    /// Merges one backend-native callback timing snapshot into Service metrics.
    pub fn record_callback_timing(&mut self, timing: crate::CallbackTimingSummary) {
        self.callback_timing = timing;
    }

    /// Saves the current CommandBus snapshot and revision through float-persist.
    pub fn save_project(
        &mut self,
        project_dir: impl AsRef<Path>,
        app_version: &str,
    ) -> Result<EngineSaveResult, EngineServiceError> {
        self.save_project_with_context(project_dir, app_version, None, None)
    }

    fn save_project_with_context(
        &mut self,
        project_dir: impl AsRef<Path>,
        app_version: &str,
        context: Option<ApplyContext>,
        expected_revision: Option<ProjectRevision>,
    ) -> Result<EngineSaveResult, EngineServiceError> {
        self.check_save_revision(expected_revision)?;
        // Capturing opaque native state may take seconds and must never pause
        // a live transport. The already persisted state_ref remains valid;
        // an explicit save after stopping captures the newest plug-in UI state.
        let active =
            self.runtime.transport().is_playing() || self.runtime.transport().is_recording();
        let plugin_state_capture_deferred = active
            && self.bus.project().tracks().iter().any(|track| {
                track
                    .chain()
                    .iter()
                    .any(|effect| effect.plugin_id().backend != PluginBackendKind::BuiltIn)
            });
        let failed_instances = if !active {
            self.persist_live_plugin_states_with_context(project_dir.as_ref(), context)?
        } else {
            Vec::new()
        };
        self.persist_project_snapshot(
            project_dir.as_ref(),
            app_version,
            plugin_state_capture_deferred,
            failed_instances,
        )
    }

    fn check_save_revision(
        &self,
        expected: Option<ProjectRevision>,
    ) -> Result<(), EngineServiceError> {
        if let Some(expected) = expected
            && expected != self.bus.revision()
        {
            return Err(CommandError::StaleDraft {
                base: expected.get(),
                current: self.bus.revision().get(),
            }
            .into());
        }
        Ok(())
    }

    fn persist_project_snapshot(
        &mut self,
        project_dir: &Path,
        app_version: &str,
        plugin_state_capture_deferred: bool,
        failed_instances: Vec<InstanceId>,
    ) -> Result<EngineSaveResult, EngineServiceError> {
        // An explicit save is the point where the caller already expects durability,
        // so settle the background history log against the same project state.
        self.flush_history_log();
        let persisted = float_persist::save_project(
            project_dir,
            self.bus.project(),
            self.bus.revision(),
            app_version,
        )?;
        let saved_plugin_states = plugin_state_refs(self.bus.project());
        self.capture_outcome_sequence = self.capture_outcome_sequence.saturating_add(1);
        Ok(EngineSaveResult {
            persisted,
            saved_plugin_states,
            capture_outcome_sequence: self.capture_outcome_sequence,
            plugin_state_capture_deferred,
            plugin_state_capture_incomplete: !failed_instances.is_empty(),
            plugin_state_capture_failed_instances: failed_instances,
        })
    }

    /// v3 §8 Phase 1: writes one rotating autosave generation (never the commit point).
    pub fn autosave_project(
        &mut self,
        project_dir: impl AsRef<Path>,
        app_version: &str,
        sequence: u64,
        max_generations: usize,
    ) -> Result<PathBuf, EngineServiceError> {
        Ok(self
            .autosave_project_status(project_dir, app_version, sequence, max_generations)?
            .path)
    }

    /// Writes an autosave without discarding this request's capture outcome.
    pub fn autosave_project_status(
        &mut self,
        project_dir: impl AsRef<Path>,
        app_version: &str,
        sequence: u64,
        max_generations: usize,
    ) -> Result<EngineAutosaveResult, EngineServiceError> {
        let project_dir = project_dir.as_ref();
        let base_manifest_hash = float_persist::current_manifest_fingerprint(project_dir)?;
        self.autosave_project_status_with_base_manifest(
            project_dir,
            app_version,
            sequence,
            max_generations,
            base_manifest_hash,
        )
    }

    fn autosave_project_status_with_base_manifest(
        &mut self,
        project_dir: &Path,
        app_version: &str,
        sequence: u64,
        max_generations: usize,
        base_manifest_hash: Option<String>,
    ) -> Result<EngineAutosaveResult, EngineServiceError> {
        // Capturing native plug-in state is a blocking control-plane operation.
        // During playback, save the latest committed project and retain each
        // plug-in's last persisted state reference instead of stopping transport.
        let active =
            self.runtime.transport().is_playing() || self.runtime.transport().is_recording();
        let mut autosave_bus = self.bus.clone();
        let control_guard = (!active)
            .then(|| self.runtime.begin_plugin_control_capture())
            .flatten();
        let (incomplete, recovery_ahead_of_manifest) = if active {
            (false, false)
        } else {
            let (captured, skipped) = self.capture_for_save(control_guard.as_ref());
            let (failed_instances, _, recovery_ahead) =
                Self::persist_autosave_states(project_dir, &captured, &mut autosave_bus, &skipped)?;
            (!failed_instances.is_empty(), recovery_ahead)
        };
        let deferred = active
            && self.bus.project().tracks().iter().any(|track| {
                track
                    .chain()
                    .iter()
                    .any(|effect| effect.plugin_id().backend != PluginBackendKind::BuiltIn)
            });
        let path = float_persist::write_autosave_with_base_manifest(
            project_dir,
            autosave_bus.project(),
            self.bus.revision(),
            app_version,
            sequence,
            max_generations,
            base_manifest_hash,
        )?;
        self.capture_outcome_sequence = self.capture_outcome_sequence.saturating_add(1);
        Ok(EngineAutosaveResult {
            path,
            capture_outcome_sequence: self.capture_outcome_sequence,
            plugin_state_capture_deferred: deferred,
            plugin_state_capture_incomplete: incomplete,
            recovery_ahead_of_manifest,
        })
    }

    fn capture_for_save(
        &self,
        control_guard: Option<&crate::runtime::PluginControlCaptureGuard>,
    ) -> (crate::graph::ExternalPluginStateCapture, Vec<InstanceId>) {
        let mut skipped = if control_guard.is_some() && self.compiler.external_clap.is_some() {
            self.committed_lane_targets(&self.runtime.live_external_instances())
        } else {
            vec![]
        };
        let mut captured = if skipped.is_empty() {
            self.runtime
                .capture_external_plugin_states_guarded(self.bus.project(), control_guard)
        } else {
            self.runtime
                .capture_except_guarded(self.bus.project(), control_guard, &skipped)
        };
        captured.no_clap_state.retain(|id| {
            clap_edit_effect(self.bus.project(), *id).is_some_and(|e| e.state_ref().is_none())
        });
        captured
            .failed_instances
            .retain(|id| !captured.no_clap_state.contains(id));
        skipped.append(&mut captured.no_clap_state);
        (captured, skipped)
    }

    fn persist_live_plugin_states_with_context(
        &mut self,
        project_dir: &Path,
        context: Option<ApplyContext>,
    ) -> Result<Vec<InstanceId>, EngineServiceError> {
        let control_guard = self.runtime.begin_plugin_control_capture();
        let (captured, skipped) = self.capture_for_save(control_guard.as_ref());
        self.persist_captured_live_plugin_states_with_context(
            project_dir,
            &captured,
            context,
            &skipped,
        )
    }

    #[cfg(test)]
    fn persist_captured_live_plugin_states(
        &mut self,
        project_dir: &Path,
        captured: &crate::graph::ExternalPluginStateCapture,
    ) -> Result<Vec<InstanceId>, EngineServiceError> {
        self.persist_captured_live_plugin_states_with_context(project_dir, captured, None, &[])
    }

    fn persist_captured_live_plugin_states_with_context(
        &mut self,
        project_dir: &Path,
        captured: &crate::graph::ExternalPluginStateCapture,
        context: Option<ApplyContext>,
        skipped: &[InstanceId],
    ) -> Result<Vec<InstanceId>, EngineServiceError> {
        self.persist_capture(
            project_dir,
            captured,
            context,
            CaptureProjection::CommittedClap(skipped),
        )
    }
    fn persist_capture(
        &mut self,
        project_dir: &Path,
        captured: &crate::graph::ExternalPluginStateCapture,
        context: Option<ApplyContext>,
        projection: CaptureProjection<'_>,
    ) -> Result<Vec<InstanceId>, EngineServiceError> {
        let mut stored = Vec::new();
        let semantic_captured_states = self.compiler.tracks_captured_state_locations();
        let before_effects = semantic_captured_states.then(|| {
            self.bus
                .project()
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .cloned()
                .collect::<Vec<_>>()
        });
        let (failed_instances, result, _) = Self::stage_captured_plugin_states(
            project_dir,
            captured,
            &mut self.bus,
            projection,
            context,
            true,
            semantic_captured_states.then_some(&mut stored),
        )?;
        if semantic_captured_states {
            for (instance, state_ref, bytes) in stored {
                let before = before_effects
                    .as_ref()
                    .and_then(|effects| effects.iter().find(|effect| effect.id() == instance));
                let after = self
                    .bus
                    .project()
                    .tracks()
                    .iter()
                    .flat_map(|track| track.chain())
                    .find(|effect| {
                        effect.id() == instance && effect.state_ref() == Some(&state_ref)
                    });
                if let (Some(before), Some(after)) = (before, after)
                    && !failed_instances.contains(&instance)
                    && float_persist::load_plugin_state(project_dir, &state_ref)
                        .is_ok_and(|loaded| loaded == bytes)
                {
                    self.compiler.register_captured_state_location(
                        before.clone(),
                        after.clone(),
                        state_ref,
                        project_dir,
                        bytes,
                    );
                }
            }
        }
        if let Some(result) = result {
            self.log_history_entry(result.audit_entry(), result.revision());
            self.notify_revision();
        }
        Ok(failed_instances)
    }

    /// Persists captured blobs and applies their refs to the supplied bus.
    /// Autosave passes a detached CommandBus clone; manual Save passes the live bus.
    fn persist_autosave_states(
        project_dir: &Path,
        captured: &crate::graph::ExternalPluginStateCapture,
        bus: &mut CommandBus,
        skipped: &[InstanceId],
    ) -> Result<(Vec<InstanceId>, Option<MaintenanceCommitResult>, bool), EngineServiceError> {
        Self::stage_captured_plugin_states(
            project_dir,
            captured,
            bus,
            CaptureProjection::Recovery(skipped),
            None,
            true,
            None,
        )
    }

    #[cfg(test)]
    fn persist_captured_plugin_states_to_bus(
        project_dir: &Path,
        captured: &crate::graph::ExternalPluginStateCapture,
        bus: &mut CommandBus,
        recovery_projection: bool,
    ) -> Result<(Vec<InstanceId>, Option<MaintenanceCommitResult>, bool), EngineServiceError> {
        Self::persist_captured_plugin_states_to_bus_with_context(
            project_dir,
            captured,
            bus,
            recovery_projection,
            None,
        )
    }

    #[cfg(test)]
    fn persist_captured_plugin_states_to_bus_with_context(
        project_dir: &Path,
        captured: &crate::graph::ExternalPluginStateCapture,
        bus: &mut CommandBus,
        recovery_projection: bool,
        context: Option<ApplyContext>,
    ) -> Result<(Vec<InstanceId>, Option<MaintenanceCommitResult>, bool), EngineServiceError> {
        Self::stage_captured_plugin_states(
            project_dir,
            captured,
            bus,
            if recovery_projection {
                CaptureProjection::Recovery(&[])
            } else {
                CaptureProjection::Live
            },
            context,
            true,
            None,
        )
    }

    fn stage_captured_plugin_states(
        project_dir: &Path,
        captured: &crate::graph::ExternalPluginStateCapture,
        bus: &mut CommandBus,
        mut projection: CaptureProjection<'_>,
        context: Option<ApplyContext>,
        update_runtime: bool,
        mut stored: Option<&mut Vec<(InstanceId, float_core::StateBlobRef, Vec<u8>)>>,
    ) -> Result<(Vec<InstanceId>, Option<MaintenanceCommitResult>, bool), EngineServiceError> {
        let recovery_projection = matches!(projection, CaptureProjection::Recovery(_));
        let expected = |id| !matches!(&projection, CaptureProjection::CommittedClap(excluded) | CaptureProjection::Recovery(excluded) if excluded.contains(&id));
        let mut failed_instances = captured.failed_instances.clone();
        let successful_instances = captured
            .states
            .iter()
            .map(|(instance, _)| *instance)
            .collect::<std::collections::HashSet<_>>();
        // A degraded processor may have no runtime node at all. Report it as
        // incomplete while leaving its last persisted state_ref untouched.
        for effect in bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .filter(|effect| effect.plugin_id().backend != PluginBackendKind::BuiltIn)
        {
            if expected(effect.id()) && !successful_instances.contains(&effect.id()) {
                failed_instances.push(effect.id());
            }
        }
        if std::env::var_os("FLOAT_SANDBOX_DIAGNOSTICS").is_some() {
            for track in bus.project().tracks() {
                for effect in track.chain() {
                    if effect.plugin_id().backend != PluginBackendKind::BuiltIn
                        && expected(effect.id())
                        && !successful_instances.contains(&effect.id())
                    {
                        let reason = if captured.failed_instances.contains(&effect.id()) {
                            "capture_rejected"
                        } else {
                            "no_capture_result"
                        };
                        eprintln!(
                            "plugin_capture instance={:?} track={:?} plugin={:?} reason={reason}",
                            effect.id(),
                            track.name(),
                            effect.plugin_id()
                        );
                    }
                }
            }
        }
        failed_instances.sort_by_key(|instance| instance.as_uuid());
        failed_instances.dedup();

        // Record candidate hashes before writing any blob. If a later blob or
        // autosave write fails, GC can still reclaim the unreferenced payload
        // after the normal grace period and a later committed save.
        let recovery_candidates_recorded =
            if matches!(&projection, CaptureProjection::Retiring { .. }) {
                // Editing must validate every target before recording anything.
                true
            } else {
                let candidate_hashes = captured
                    .states
                    .iter()
                    .map(|(_, bytes)| blake3::hash(bytes).to_hex().to_string())
                    .collect();
                record_capture_candidates(project_dir, bus.revision(), candidate_hashes).is_ok()
            };
        if !recovery_candidates_recorded {
            failed_instances.extend(captured.states.iter().map(|(instance, _)| *instance));
        }

        let mut commands = Vec::new();
        let mut readings = std::collections::HashMap::new();
        let mut authoritative_commits = Vec::new();
        let mut reflected_updates = Vec::new();
        let mut recovery_ahead_of_manifest = false;
        for (instance, bytes) in &captured.states {
            let instance = *instance;
            if !recovery_candidates_recorded {
                continue;
            }
            let boundary = captured
                .sandbox_boundaries
                .iter()
                .find(|boundary| boundary.instance == instance);
            if boundary.is_some_and(|boundary| {
                !boundary
                    .chain
                    .editor_capture_token_is_current(boundary.token)
            }) {
                failed_instances.push(instance);
                continue;
            }
            // A hosted CLAP state is a complete, stopped snapshot, including its
            // live parameter values. Replaying older model overrides after loading
            // that blob would undo vendor/automation changes during a mere reorder.
            let committed_effect = bus
                .project()
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .find(|effect| effect.id() == instance);
            let hosted_snapshot = committed_effect
                .is_some_and(|effect| crate::graph::is_retained_self_clap(effect.plugin_id()));
            let has_overrides = committed_effect.is_some_and(|effect| !effect.params().is_empty());
            let editor_authoritative =
                boundary.is_some_and(|boundary| boundary.token.requires_authoritative_commit());
            let retiring = matches!(&projection, CaptureProjection::Retiring { instances, .. } if instances.contains(&instance));
            let departure = retiring
                && matches!(
                    &projection,
                    CaptureProjection::Retiring { undo: Some(_), .. }
                );
            let authoritative = editor_authoritative || hosted_snapshot;
            let committed_hash = committed_effect
                .and_then(|effect| effect.state_ref())
                .map(|state| state.hash.clone());
            // A preset load or Undo changes the committed state before the live
            // graph rebuilds this child. Until then the child still holds the
            // previous state, and capturing it would silently revert the load.
            // Editor gestures stay authoritative: the child is then the source.
            //
            // A child restored from a stored blob whose window was never opened
            // still holds exactly that blob. Some vendors apply a restored
            // preset asynchronously and report their default state meanwhile
            // (Massive X), so capturing it would replace the preset with silence.
            if !authoritative
                && boundary.is_some_and(|boundary| {
                    let reflected = boundary.chain.reflected_state();
                    reflected
                        .as_ref()
                        .is_some_and(|reflected| *reflected != committed_hash)
                        || (matches!(reflected, Some(Some(_)))
                            // A retiring CLAP has completed its restore packet and
                            // can now differ from the preset (e.g. first-key Undo).
                            && !(retiring && boundary.chain.is_clap_child())
                            && !boundary.chain.editor_was_opened())
                })
            {
                if retiring {
                    // A matching saved state proves the rollback despite the
                    // reflected-state guard. Carry it across this endpoint,
                    // preserving the overrides on the currently loaded side.
                    match committed_hash {
                        Some(hash) if blake3::hash(bytes).to_hex().as_str() == hash => {
                            if departure {
                                commands.push(Command::LoadPluginPreset(LoadPluginPreset {
                                    instance,
                                    preset_ref: hash,
                                    clear_parameter_overrides: false,
                                }));
                            }
                        }
                        _ => failed_instances.push(instance),
                    }
                }
                continue;
            }
            // A snapshot of the processor that is about to leave must restore the
            // captured state, not replay older overrides on top of that state.
            // An external CLAP may still be waiting for its first process event.
            // Its retiring blob alone does not supersede explicit host values.
            let authoritative = (authoritative
                || (retiring && !boundary.is_some_and(|b| b.chain.is_clap_child())))
                && !boundary.is_some_and(|b| b.token.native_restore_pending());
            let state_ref = if let CaptureProjection::Retiring { blobs, .. } = &mut projection {
                let hash = blake3::hash(bytes).to_hex().to_string();
                blobs.entry(hash.clone()).or_insert_with(|| bytes.clone());
                float_core::StateBlobRef { hash }
            } else {
                match float_persist::store_plugin_state(project_dir, bytes) {
                    Ok(state_ref) => state_ref,
                    Err(_) => {
                        // Blob storage failure must not discard arrangement recovery.
                        failed_instances.push(instance);
                        continue;
                    }
                }
            };
            if let Some(stored) = stored.as_deref_mut() {
                stored.push((instance, state_ref.clone(), bytes.clone()));
            }
            if !departure
                && committed_hash.as_deref() == Some(state_ref.hash.as_str())
                && !editor_authoritative
                && !(hosted_snapshot && has_overrides)
            {
                continue;
            }
            recovery_ahead_of_manifest |= recovery_projection;
            if update_runtime
                && !recovery_projection
                && let Some(boundary) = boundary
            {
                reflected_updates.push((Arc::clone(&boundary.chain), state_ref.hash.clone()));
            }
            let mut clear_parameter_overrides = authoritative && (hosted_snapshot || retiring);
            if retiring
                && authoritative
                && let (Some(effect), Some(b)) = (committed_effect, boundary)
                && effect.plugin_id().backend != PluginBackendKind::Vst3
                && let CaptureProjection::Retiring { deadline, .. } = &projection
            {
                let parse = crate::graph::sandbox_parameter_id;
                let mut missing = effect.params().clone();
                missing.retain(|k, v| {
                    parse(k).is_some_and(|id| !b.chain.parameter_event_is_valid(lane_event(id, *v)))
                });
                let ids = missing.keys().filter_map(|k| parse(k)).collect::<Vec<_>>();
                let replies = b.chain.read_overrides(&ids, *deadline);
                missing
                    .retain(|k, _| parse(k).is_some_and(|id| replies.get(&id) == Some(&Ok(None))));
                readings.insert(instance, missing);
            } else if editor_authoritative
                && !retiring
                && !hosted_snapshot
                && let (Some(effect), Some(b)) = (committed_effect, boundary)
            {
                let mut values = effect.params().clone();
                values.retain(|key, current| {
                    let Some(id) = crate::graph::sandbox_parameter_id(key) else {
                        return true;
                    };
                    if b.chain.native_restore_pending_for(id)
                        || native_lanes(bus.project())
                            .any(|(target, _, _)| target == (instance, id))
                    {
                        return true;
                    }
                    let value = match b.readings.get(&id) {
                        Some(Ok(Some(value))) => *value,
                        // Only VST3 lacks queries; AU and CLAP report missing IDs.
                        Some(Ok(None)) if effect.plugin_id().backend == PluginBackendKind::Vst3 => {
                            return false;
                        }
                        _ => return true,
                    };
                    if value != f64::from(*current as f32)
                        && b.chain.parameter_event_is_valid(lane_event(id, value))
                    {
                        *current = value;
                    }
                    true
                });
                // Replay survivors after a clear, otherwise only changed values.
                clear_parameter_overrides = values.len() != effect.params().len();
                values.retain(|k, v| clear_parameter_overrides || effect.params()[k] != *v);
                if !values.is_empty() {
                    readings.insert(instance, values);
                }
            }
            commands.push(Command::LoadPluginPreset(LoadPluginPreset {
                instance,
                preset_ref: state_ref.hash,
                clear_parameter_overrides,
            }));
            if let Some(boundary) = boundary.filter(|_| authoritative && update_runtime) {
                if boundary.incomplete() {
                    failed_instances.push(instance);
                } else if !recovery_projection || !has_overrides {
                    // Autosave changes a detached bus, not the live overrides.
                    authoritative_commits.push((instance, boundary));
                }
            }
        }
        failed_instances.sort_by_key(|instance| instance.as_uuid());
        failed_instances.dedup();
        if commands.is_empty() {
            return Ok((failed_instances, None, recovery_ahead_of_manifest));
        }
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        let context = context.unwrap_or_else(|| {
            let count = commands.len() + readings.values().map(|v| v.len()).sum::<usize>();
            let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, count);
            ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy)
                .with_source(ActionSource::Ui)
                .with_action_id(ActionId::new("persistence.capture_plugin_state"))
        });
        let batch = Batch::new("Capture live plug-in state", commands);
        let result = match projection {
            CaptureProjection::Retiring {
                instances,
                undo: Some(undo),
                ..
            } => bus.apply_history_departure_plugin_state_maintenance(
                batch, context, undo, instances, readings,
            )?,
            _ => bus.apply_plugin_state_maintenance_with_readings(batch, context, readings)?,
        };
        // The children now reflect the blobs their captures were stored as.
        for (chain, hash) in reflected_updates {
            chain.set_reflected_state(Some(hash));
        }
        for (instance, boundary) in authoritative_commits {
            if !boundary
                .chain
                .acknowledge_authoritative_editor_state(boundary.token)
            {
                failed_instances.push(instance);
            }
        }
        failed_instances.sort_by_key(|instance| instance.as_uuid());
        failed_instances.dedup();
        Ok((failed_instances, Some(result), recovery_ahead_of_manifest))
    }

    /// Returns decimated min/max peak pairs as raw f32 bytes for the given media and range.
    ///
    /// Phase 1: coarse zoom levels are served from the precomputed peak pyramid;
    /// zoomed-in queries below the pyramid base bin fall back to raw decimation.
    pub fn query_peaks(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Option<Vec<u8>> {
        self.query_peaks_with_coverage(media_id, channel, start_frame, end_frame, bins)
            .map(|result| result.data)
    }

    /// Returns peaks together with the exact media interval represented by the bins.
    pub fn query_peaks_with_coverage(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Option<PeakQueryResult> {
        let buffer = self.media.get(&media_id)?;
        let covered_start = start_frame.min(buffer.frames() as u64);
        let covered_end = end_frame.min(buffer.frames() as u64).max(covered_start);
        let clamped = covered_start != start_frame || covered_end != end_frame;
        if let Some(pyramid) = self.peaks.get(&media_id)
            && pyramid.can_serve(covered_start, covered_end, bins)
            && let Some(pairs) = pyramid.query(channel, covered_start, covered_end, bins)
        {
            let mut result = Vec::with_capacity(pairs.len() * 4);
            for value in pairs {
                result.extend_from_slice(&value.to_le_bytes());
            }
            return Some(PeakQueryResult {
                channels: buffer.channels(),
                data: result,
                start_frame: covered_start,
                end_frame: covered_end,
                clamped,
            });
        }
        let channels = usize::from(buffer.channels());
        let ch = usize::from(channel);
        if ch >= channels {
            return None;
        }
        let start = covered_start as usize;
        let end = covered_end as usize;
        let bins = bins as usize;
        if bins == 0 {
            return Some(PeakQueryResult {
                channels: buffer.channels(),
                data: Vec::new(),
                start_frame: covered_start,
                end_frame: covered_end,
                clamped,
            });
        }
        if start >= end {
            let zeros = vec![0u8; bins * 8];
            return Some(PeakQueryResult {
                channels: buffer.channels(),
                data: zeros,
                start_frame: covered_start,
                end_frame: covered_end,
                clamped,
            });
        }
        let frame_count = end - start;
        let samples = buffer.samples();
        let mut result = Vec::with_capacity(bins * 8);
        for bin in 0..bins {
            let bin_start = start + bin * frame_count / bins;
            let bin_end = (start + (bin + 1) * frame_count / bins)
                .max(bin_start + 1)
                .min(end);
            let mut min_val = f32::INFINITY;
            let mut max_val = f32::NEG_INFINITY;
            for frame in bin_start..bin_end {
                let s = samples[frame * channels + ch];
                if s < min_val {
                    min_val = s;
                }
                if s > max_val {
                    max_val = s;
                }
            }
            if min_val == f32::INFINITY {
                min_val = 0.0;
                max_val = 0.0;
            }
            result.extend_from_slice(&min_val.to_le_bytes());
            result.extend_from_slice(&max_val.to_le_bytes());
        }
        Some(PeakQueryResult {
            channels: buffer.channels(),
            data: result,
            start_frame: covered_start,
            end_frame: covered_end,
            clamped,
        })
    }

    /// Performs ordered final graph retirement after the detached RT processor is dropped.
    pub fn shutdown(self) -> Result<RuntimeMetrics, EngineServiceError> {
        self.flush_history_log();
        let (timing, xrun_count) = self.timing_and_xruns();
        let mut metrics = self.runtime.shutdown()?;
        metrics.xrun_count = xrun_count;
        metrics.callback_median_ns = timing.median_ns;
        metrics.callback_p99_ns = timing.p99_ns;
        metrics.callback_worst_ns = timing.max_ns;
        metrics.callback_timing_kind = timing.kind;
        Ok(metrics)
    }
}

/// Renders one stable command kind in its serialized snake_case form without serde.
fn kind_to_snake_case(kind: float_core::CommandKind) -> String {
    let debug = format!("{kind:?}");
    let mut snake = String::with_capacity(debug.len() + 4);
    for (index, character) in debug.chars().enumerate() {
        if character.is_ascii_uppercase() {
            if index > 0 {
                snake.push('_');
            }
            snake.push(character.to_ascii_lowercase());
        } else {
            snake.push(character);
        }
    }
    snake
}

/// Convenience constructor for a user-originated execute context.
pub fn service_user_context(timestamp: i64, policy: CommandPolicy) -> ApplyContext {
    ApplyContext::execute(Actor::User, Timestamp::new(timestamp), policy)
}

#[cfg(test)]
#[path = "service/export_boundary_tests.rs"]
mod export_boundary_tests;

#[cfg(test)]
#[path = "service/export_precompute_cancel_tests.rs"]
mod export_precompute_cancel_tests;

#[cfg(test)]
mod export_artifact_provenance_tests {
    use super::*;

    fn run_export(
        service: &mut EngineService,
        output_path: PathBuf,
        is_stem: bool,
    ) -> ExportProgress {
        let active = Arc::clone(&service.export_active);
        let (sender, receiver) = mpsc::channel();
        service
            .export_audio(
                ExportConfig {
                    output_path,
                    target_hz: 44_100,
                    bits_per_sample: 16,
                    range_kind: "loop".into(),
                    is_stem,
                    tail_seconds: 0.0,
                },
                Box::new(move |progress| {
                    if progress.done {
                        let _ = sender.send((progress, active.load(Ordering::Acquire)));
                    }
                }),
            )
            .unwrap();
        let (progress, active_at_terminal) =
            receiver.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(
            !active_at_terminal,
            "terminal callback observed active export flag"
        );
        progress
    }

    #[test]
    fn export_manifest_directory_sync_respects_the_platform_boundary() {
        // Keep ordinary directory opens out of the cross-platform publisher.
        // Non-Unix platforms cannot open and flush directories as normal files.
        let source = include_str!("service.rs");
        let publisher = source
            .split("fn persist_export_manifest(")
            .nth(1)
            .unwrap()
            .split("fn serialize_bounded_export_manifest(")
            .next()
            .unwrap();
        assert!(
            !publisher.contains("std::fs::File::open(parent)"),
            "manifest publisher must delegate directory durability to the platform-gated helper"
        );
    }

    #[cfg(windows)]
    #[test]
    fn export_manifest_windows_publication_and_recovery() {
        // Both operations use real files and exercise the Windows publication path.
        completed_file_provenance_hashes_closed_bytes_and_roundtrips_manifest();
        recovered_manifest_is_project_bound_and_rejects_changed_output_bytes();
    }

    #[test]
    fn completed_file_provenance_hashes_closed_bytes_and_roundtrips_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("mix.wav");
        std::fs::write(&output, b"closed render bytes").unwrap();
        let job_id = uuid::Uuid::new_v4().to_string();
        let artifact = ExportArtifactFile::from_staged_file(&output, &output, None).unwrap();
        assert_eq!(artifact.byte_length, 19);
        assert_eq!(
            artifact.blake3,
            blake3::hash(b"closed render bytes").to_hex().to_string()
        );
        let provenance = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id,
            project_id: float_core::ProjectId::from_uuid(uuid::Uuid::nil()),
            project_sample_rate_hz: 48_000,
            output_sample_rate_hz: 48_000,
            bits_per_sample: 16,
            output_path: output.clone(),
            render_revision: 42,
            selected_start_sample: 120,
            selected_end_sample: 240,
            rendered_end_sample: 240,
            tail_samples: 0,
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            readiness_notes: Vec::new(),
            scope: ExportSignalScope::ProjectMix,
            files: vec![artifact],
            manifest_path: None,
            durable: false,
        };
        let manifest_dir = prepare_export_manifest_dir(&dir.path().join("exports")).unwrap();
        let manifest = persist_export_manifest(
            &export_manifest_path(&manifest_dir, &provenance.job_id),
            &provenance,
        )
        .unwrap();
        let loaded: ExportArtifactProvenance =
            serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        assert_eq!(loaded.render_revision, 42);
        assert_eq!(loaded.files[0].byte_length, 19);
        assert_eq!(loaded.files[0].blake3, provenance.files[0].blake3);
        assert!(loaded.durable);
        assert_eq!(loaded.manifest_path.as_deref(), Some(manifest.as_path()));
        assert_eq!(manifest.parent(), Some(manifest_dir.as_path()));
    }

    #[test]
    fn staged_render_hash_does_not_read_replacement_at_final_destination() {
        let dir = tempfile::tempdir().unwrap();
        let staged = dir.path().join("staged.wav");
        let destination = dir.path().join("final.wav");
        std::fs::write(&staged, b"this render").unwrap();
        std::fs::write(&destination, b"foreign replacement").unwrap();
        let provenance = ExportArtifactFile::from_staged_file(&staged, &destination, None).unwrap();
        assert_eq!(provenance.path, destination);
        assert_eq!(provenance.byte_length, 11);
        assert_eq!(
            provenance.blake3,
            blake3::hash(b"this render").to_hex().to_string()
        );
        assert_ne!(
            provenance.blake3,
            blake3::hash(b"foreign replacement").to_hex().to_string()
        );
    }

    #[test]
    fn manifest_collision_fails_without_replacing_user_file() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("mix.wav");
        std::fs::write(&output, b"audio").unwrap();
        let job_id = uuid::Uuid::new_v4().to_string();
        let manifest_dir = prepare_export_manifest_dir(&dir.path().join("exports")).unwrap();
        let sidecar = export_manifest_path(&manifest_dir, &job_id);
        std::fs::write(&sidecar, b"user-owned").unwrap();
        assert!(ensure_manifest_destination_available(&sidecar).is_err());
        let provenance = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id,
            project_id: float_core::ProjectId::from_uuid(uuid::Uuid::nil()),
            project_sample_rate_hz: 48_000,
            output_sample_rate_hz: 48_000,
            bits_per_sample: 16,
            output_path: output.clone(),
            render_revision: 1,
            selected_start_sample: 0,
            selected_end_sample: 1,
            rendered_end_sample: 1,
            tail_samples: 0,
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            readiness_notes: Vec::new(),
            scope: ExportSignalScope::ProjectMix,
            files: vec![],
            manifest_path: None,
            durable: false,
        };
        assert!(persist_export_manifest(&sidecar, &provenance).is_err());
        assert_eq!(std::fs::read(sidecar).unwrap(), b"user-owned");
        assert_eq!(std::fs::read(output).unwrap(), b"audio");
    }

    #[test]
    fn oversized_serialized_manifest_is_rejected_before_publication() {
        let dir = tempfile::tempdir().unwrap();
        let output = normalized_absolute_output(&dir.path().join("mix.wav")).unwrap();
        std::fs::write(&output, b"previous user audio").unwrap();
        let mut publication = StemExportPublication::new(&output).unwrap();
        let staged = publication.stage(output.clone());
        std::fs::write(&staged, b"new audio").unwrap();
        let output_file = ExportArtifactFile::from_staged_file(&staged, &output, None).unwrap();
        let job_id = uuid::Uuid::new_v4().to_string();
        let provenance = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id: job_id.clone(),
            project_id: float_core::ProjectId::from_uuid(uuid::Uuid::nil()),
            project_sample_rate_hz: 48_000,
            output_sample_rate_hz: 48_000,
            bits_per_sample: 16,
            output_path: output.clone(),
            render_revision: 1,
            selected_start_sample: 0,
            selected_end_sample: 1,
            rendered_end_sample: 1,
            tail_samples: 0,
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: vec!["x".repeat(1024 * 1024)],
            readiness_notes: Vec::new(),
            scope: ExportSignalScope::ProjectMix,
            files: vec![output_file],
            manifest_path: None,
            durable: false,
        };

        let manifest_dir = prepare_export_manifest_dir(&dir.path().join("exports")).unwrap();
        let mut durable = provenance.clone();
        durable.manifest_path = Some(export_manifest_path(&manifest_dir, &job_id));
        durable.durable = true;
        assert!(serialize_bounded_export_manifest(&durable).is_err());
        drop(publication);
        assert!(
            persist_export_manifest(&export_manifest_path(&manifest_dir, &job_id), &provenance)
                .is_err()
        );
        assert_eq!(std::fs::read(output).unwrap(), b"previous user audio");
    }

    #[test]
    fn empty_project_stem_export_rejects_before_acceptance_or_publication() {
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x8118)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            Vec::new(),
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        assert!(service.runtime.transport().set_loop(true, 0, 128));
        let dir = tempfile::tempdir().unwrap();
        let (sender, receiver) = mpsc::channel();
        let result = service.export_audio(
            ExportConfig {
                output_path: dir.path().join("stems.wav"),
                target_hz: 48_000,
                bits_per_sample: 16,
                range_kind: "loop".into(),
                is_stem: true,
                tail_seconds: 0.0,
            },
            Box::new(move |progress| {
                sender.send(progress).unwrap();
            }),
        );
        let error = result.expect_err("empty stems must be rejected synchronously");
        assert_eq!(
            error.to_string(),
            "stem export requires at least one Audio, Midi, or Bus track"
        );
        assert!(!service.export_active.load(Ordering::Acquire));
        service.shutdown().unwrap();
        assert_eq!(
            receiver.try_iter().count(),
            0,
            "rejected export must not emit progress or success"
        );
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            0,
            "rejected export must leave no output, manifest, or staging directory"
        );
    }

    #[test]
    fn stem_export_rejects_257_files_before_rendering() {
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x8119)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let tracks = (0..257)
            .map(|index| {
                float_core::Track::new(
                    TrackId::from_uuid(uuid::Uuid::from_u128(0x8200 + index)),
                    float_core::TrackKind::Midi,
                    format!("Track {index}"),
                )
            })
            .collect();
        let project =
            Project::new(meta, tracks, float_core::MixerState::default(), Vec::new()).unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        assert!(service.runtime.transport().set_loop(true, 0, 1));
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("stems.wav");
        std::fs::write(&output, b"previous user audio").unwrap();
        let error = service
            .export_audio(
                ExportConfig {
                    output_path: output.clone(),
                    target_hz: 48_000,
                    bits_per_sample: 16,
                    range_kind: "loop".into(),
                    is_stem: true,
                    tail_seconds: 0.0,
                },
                Box::new(|_| {}),
            )
            .unwrap_err();
        assert!(matches!(error, EngineServiceError::TooManyExportFiles));
        assert_eq!(std::fs::read(output).unwrap(), b"previous user audio");
        service.shutdown().unwrap();
    }

    #[test]
    fn export_file_count_accepts_the_recovery_limit() {
        assert!(validate_export_file_count(MAX_EXPORT_ARTIFACT_FILES).is_ok());
        assert!(matches!(
            validate_export_file_count(MAX_EXPORT_ARTIFACT_FILES + 1),
            Err(EngineServiceError::TooManyExportFiles)
        ));
    }

    #[test]
    fn publication_rolls_back_prior_audio_when_unique_manifest_is_claimed_after_preflight() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("mix.wav");
        std::fs::write(&output, b"previous user audio").unwrap();
        let job_id = uuid::Uuid::new_v4().to_string();
        let manifest_dir = prepare_export_manifest_dir(&dir.path().join("exports")).unwrap();
        let sidecar = export_manifest_path(&manifest_dir, &job_id);
        ensure_manifest_destination_available(&sidecar).unwrap();
        let mut publication = StemExportPublication::new(&output).unwrap();
        let staged = publication.stage(output.clone());
        std::fs::write(&staged, b"new render").unwrap();
        let file = ExportArtifactFile::from_staged_file(&staged, &output, None).unwrap();
        publication
            .publish_for_manifest(&AtomicBool::new(false))
            .unwrap();
        std::fs::write(&sidecar, b"foreign manifest").unwrap();
        let provenance = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id,
            project_id: float_core::ProjectId::from_uuid(uuid::Uuid::nil()),
            project_sample_rate_hz: 48_000,
            output_sample_rate_hz: 48_000,
            bits_per_sample: 16,
            output_path: output.clone(),
            render_revision: 1,
            selected_start_sample: 0,
            selected_end_sample: 1,
            rendered_end_sample: 1,
            tail_samples: 0,
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            readiness_notes: Vec::new(),
            scope: ExportSignalScope::ProjectMix,
            files: vec![file],
            manifest_path: None,
            durable: false,
        };
        assert!(persist_export_manifest(&sidecar, &provenance).is_err());
        drop(publication);
        assert_eq!(std::fs::read(output).unwrap(), b"previous user audio");
        assert_eq!(std::fs::read(sidecar).unwrap(), b"foreign manifest");
    }

    #[test]
    fn export_manifests_are_unique_per_job_and_record_format_rates() {
        let manifest_dir = tempfile::tempdir().unwrap();
        let manifest_root = prepare_export_manifest_dir(manifest_dir.path()).unwrap();
        let first = uuid::Uuid::new_v4().to_string();
        let second = uuid::Uuid::new_v4().to_string();
        let first_manifest = export_manifest_path(&manifest_root, &first);
        let second_manifest = export_manifest_path(&manifest_root, &second);
        assert_ne!(first_manifest, second_manifest);
        assert_eq!(first_manifest.parent(), Some(manifest_root.as_path()));
        assert!(first_manifest.to_string_lossy().contains(&first));

        // Retention prunes oldest manifest files first while keeping the newly written record.
        let mut created = Vec::new();
        for index in 0..5_u32 {
            let path = export_manifest_path(&manifest_root, &format!("job-{index}"));
            std::fs::write(&path, b"{}").unwrap();
            let modified = SystemTime::UNIX_EPOCH + Duration::from_secs(100 + u64::from(index));
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(modified)
                .unwrap();
            created.push(path);
        }
        let unrelated = manifest_root.join("keep.txt");
        std::fs::write(&unrelated, b"user").unwrap();
        let removed = prune_old_export_manifests(&manifest_root, &created[0], 3).unwrap();
        assert_eq!(removed, 2);
        assert!(created[0].exists(), "current manifest must be retained");
        assert!(!created[1].exists(), "oldest other manifest must be pruned");
        assert!(!created[2].exists(), "second oldest must be pruned");
        assert!(created[3].exists());
        assert!(created[4].exists());
        assert!(unrelated.exists(), "non-manifest files must be untouched");

        let project_id = float_core::ProjectId::from_uuid(uuid::Uuid::nil());
        let artifact = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id: first,
            project_id,
            project_sample_rate_hz: 48_000,
            output_sample_rate_hz: 96_000,
            bits_per_sample: 24,
            output_path: PathBuf::from("/tmp/mix.wav"),
            render_revision: 7,
            selected_start_sample: 0,
            selected_end_sample: 120,
            rendered_end_sample: 240,
            tail_samples: 120,
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            readiness_notes: Vec::new(),
            scope: ExportSignalScope::ProjectMix,
            files: Vec::new(),
            manifest_path: None,
            durable: false,
        };
        let serialized = serde_json::to_value(artifact).unwrap();
        assert_eq!(serialized["project_sample_rate_hz"], 48_000);
        assert_eq!(serialized["output_sample_rate_hz"], 96_000);
        assert_eq!(serialized["bits_per_sample"], 24);
        assert!(
            normalized_absolute_output(Path::new("relative.wav"))
                .unwrap()
                .is_absolute()
        );
    }

    fn recovery_contract_fixture() -> (tempfile::TempDir, ExportArtifactProvenance) {
        let dir = tempfile::tempdir().unwrap();
        let output = normalized_absolute_output(&dir.path().join("mix.wav")).unwrap();
        std::fs::write(&output, b"render bytes").unwrap();
        let manifest_dir = prepare_export_manifest_dir(&dir.path().join("exports")).unwrap();
        let job_id = uuid::Uuid::new_v4().to_string();
        let artifact = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id: job_id.clone(),
            project_id: float_core::ProjectId::from_uuid(uuid::Uuid::new_v4()),
            project_sample_rate_hz: 48_000,
            output_sample_rate_hz: 48_000,
            bits_per_sample: 24,
            output_path: output.clone(),
            render_revision: 12,
            selected_start_sample: 0,
            selected_end_sample: 64,
            rendered_end_sample: 96,
            tail_samples: 32,
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            readiness_notes: Vec::new(),
            scope: ExportSignalScope::ProjectMix,
            files: vec![ExportArtifactFile::from_staged_file(&output, &output, None).unwrap()],
            manifest_path: Some(export_manifest_path(&manifest_dir, &job_id)),
            durable: true,
        };
        (dir, artifact)
    }

    fn check_recovery_contract(artifact: &ExportArtifactProvenance, valid: bool) {
        let manifest = artifact.manifest_path.as_ref().unwrap();
        std::fs::write(manifest, serde_json::to_vec(artifact).unwrap()).unwrap();
        let result = recover_export_artifact(manifest, artifact.project_id, Some(&artifact.job_id));
        if valid {
            assert_eq!(result.unwrap(), *artifact);
        } else {
            assert!(
                matches!(result, Err(ExportArtifactRecoveryError::InvalidManifest)),
                "invalid scope/file contract must be rejected: {result:?}"
            );
        }
    }

    #[test]
    fn recovery_contract_rejects_empty_mix_file_list() {
        let (_dir, mut artifact) = recovery_contract_fixture();
        artifact.files.clear();
        check_recovery_contract(&artifact, false);
    }

    #[test]
    fn recovery_contract_rejects_empty_stem_file_list() {
        let (_dir, mut artifact) = recovery_contract_fixture();
        artifact.scope = ExportSignalScope::TrackStems;
        artifact.files.clear();
        check_recovery_contract(&artifact, false);
    }

    #[test]
    fn recovery_contract_rejects_mix_path_mismatch() {
        let (_dir, mut artifact) = recovery_contract_fixture();
        let other = artifact.output_path.with_file_name("other.wav");
        std::fs::copy(&artifact.output_path, &other).unwrap();
        artifact.files[0] = ExportArtifactFile::from_staged_file(&other, &other, None).unwrap();
        check_recovery_contract(&artifact, false);
    }

    #[test]
    fn recovery_contract_rejects_multiple_mix_files() {
        let (_dir, mut artifact) = recovery_contract_fixture();
        let other = artifact.output_path.with_file_name("other.wav");
        std::fs::copy(&artifact.output_path, &other).unwrap();
        artifact
            .files
            .push(ExportArtifactFile::from_staged_file(&other, &other, None).unwrap());
        check_recovery_contract(&artifact, false);
    }

    #[test]
    fn recovery_contract_rejects_empty_output_bytes() {
        let (_dir, mut artifact) = recovery_contract_fixture();
        std::fs::write(&artifact.output_path, b"").unwrap();
        artifact.files[0] = ExportArtifactFile::from_staged_file(
            &artifact.output_path,
            &artifact.output_path,
            None,
        )
        .unwrap();
        check_recovery_contract(&artifact, false);
    }

    #[test]
    fn recovery_contract_requires_unique_stem_tracks_and_paths() {
        let (_dir, mut artifact) = recovery_contract_fixture();
        artifact.scope = ExportSignalScope::TrackStems;
        artifact.files[0].track_id = Some(TrackId::from_uuid(uuid::Uuid::new_v4()));
        let other = artifact.output_path.with_file_name("other.wav");
        std::fs::copy(&artifact.output_path, &other).unwrap();
        artifact.files.push(
            ExportArtifactFile::from_staged_file(
                &other,
                &other,
                Some(TrackId::from_uuid(uuid::Uuid::new_v4())),
            )
            .unwrap(),
        );
        check_recovery_contract(&artifact, true);
        let valid = artifact.clone();
        artifact.files[1].track_id = artifact.files[0].track_id;
        check_recovery_contract(&artifact, false);
        artifact = valid.clone();
        artifact.files[1].path = artifact.files[0].path.clone();
        check_recovery_contract(&artifact, false);
        artifact = valid;
        artifact.files[1].track_id = None;
        check_recovery_contract(&artifact, false);
    }

    #[test]
    fn recovered_manifest_is_project_bound_and_rejects_changed_output_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let output = normalized_absolute_output(&dir.path().join("mix.wav")).unwrap();
        std::fs::write(&output, b"render bytes").unwrap();
        let job_id = uuid::Uuid::new_v4().to_string();
        let project_id = float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x8118));
        let mut artifact = ExportArtifactProvenance {
            schema_version: 1,
            peak_active_workers: 0,
            job_id: job_id.clone(),
            project_id,
            project_sample_rate_hz: 48_000,
            output_sample_rate_hz: 96_000,
            bits_per_sample: 24,
            output_path: output.clone(),
            render_revision: 12,
            selected_start_sample: 0,
            selected_end_sample: 64,
            rendered_end_sample: 96,
            tail_samples: 32,
            rendered_project_frames: 0,
            strict_manifests: Vec::new(),
            degraded: false,
            warnings: Vec::new(),
            readiness_notes: Vec::new(),
            scope: ExportSignalScope::ProjectMix,
            files: vec![ExportArtifactFile::from_staged_file(&output, &output, None).unwrap()],
            manifest_path: None,
            durable: false,
        };
        let manifest_dir = prepare_export_manifest_dir(&dir.path().join("exports")).unwrap();
        let manifest =
            persist_export_manifest(&export_manifest_path(&manifest_dir, &job_id), &artifact)
                .unwrap();
        artifact.durable = true;
        let recovered = recover_export_artifact(&manifest, project_id, Some(&job_id)).unwrap();
        assert_eq!(recovered.project_id, project_id);
        assert_eq!(recovered.output_sample_rate_hz, 96_000);
        assert!(matches!(
            recover_export_artifact(
                &manifest,
                float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x8119)),
                None
            ),
            Err(ExportArtifactRecoveryError::InvalidManifest)
        ));
        std::fs::write(&output, b"replacement!").unwrap();
        assert!(matches!(
            recover_export_artifact(&manifest, project_id, None),
            Err(ExportArtifactRecoveryError::FileMismatch)
        ));
    }

    #[test]
    fn sequential_mix_and_stem_exports_to_same_paths_get_distinct_manifests() {
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x8120)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let track = float_core::Track::new(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x8121)),
            float_core::TrackKind::Audio,
            "Source",
        );
        let project = Project::new(
            meta,
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        assert!(service.runtime.transport().set_loop(true, 0, 128));
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("mix.wav");
        let mix_a = run_export(&mut service, output.clone(), false);
        let mix_b = run_export(&mut service, output.clone(), false);
        let stem_a = run_export(&mut service, output.clone(), true);
        let stem_b = run_export(&mut service, output, true);
        for result in [&mix_a, &mix_b, &stem_a, &stem_b] {
            assert!(result.error.is_none(), "{:?}", result.error);
            let artifact = result.artifact.as_ref().unwrap();
            assert!(artifact.durable);
            assert_eq!(artifact.rendered_project_frames, 128);
        }
        let manifests = [mix_a, mix_b, stem_a, stem_b]
            .map(|result| result.artifact.unwrap().manifest_path.unwrap());
        assert_eq!(manifests.iter().collect::<HashSet<_>>().len(), 4);
        service.shutdown().unwrap();
    }

    #[test]
    fn render_revision_stays_fenced_while_project_advances_during_export() {
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x7701)),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let project = Project::new(
            meta,
            Vec::new(),
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let captured_revision = service.revision().get();
        let dir = tempfile::tempdir().unwrap();
        let output = normalized_absolute_output(&dir.path().join("snapshot.wav")).unwrap();
        let (started_tx, started_rx) = mpsc::sync_channel(0);
        let (release_tx, release_rx) = mpsc::sync_channel(0);
        let (progress_tx, progress_rx) = mpsc::channel();
        let first = Arc::new(AtomicBool::new(true));
        service
            .export_audio(
                ExportConfig {
                    output_path: output.clone(),
                    target_hz: 48_000,
                    bits_per_sample: 16,
                    range_kind: "all".into(),
                    is_stem: false,
                    tail_seconds: 0.0,
                },
                Box::new(move |progress| {
                    if !progress.done && first.swap(false, Ordering::AcqRel) {
                        started_tx.send(()).unwrap();
                        release_rx.recv().unwrap();
                    }
                    progress_tx.send(progress).unwrap();
                }),
            )
            .unwrap();
        started_rx.recv().unwrap();
        let track = TrackId::from_uuid(uuid::Uuid::from_u128(0x7702));
        service
            .apply_batch(
                Batch::new(
                    "Advance project during export",
                    vec![Command::AddTrack(float_core::AddTrack {
                        id: track,
                        kind: float_core::TrackKind::Audio,
                        name: "Later".into(),
                    })],
                ),
                ApplyContext::execute(
                    Actor::User,
                    Timestamp::new(1),
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 8),
                ),
            )
            .unwrap();
        let current_revision = service.revision().get();
        assert!(current_revision > captured_revision);
        release_tx.send(()).unwrap();
        let completed = loop {
            let progress = progress_rx.recv().unwrap();
            if progress.done {
                break progress;
            }
        };
        let artifact = completed.artifact.unwrap();
        assert_eq!(artifact.render_revision, captured_revision);
        assert_ne!(artifact.render_revision, current_revision);
        assert_eq!(artifact.scope, ExportSignalScope::ProjectMix);
        assert_eq!(artifact.files.len(), 1);
        let file = &artifact.files[0];
        assert_eq!(file.path, output);
        assert_eq!(
            file.byte_length,
            std::fs::metadata(&file.path).unwrap().len()
        );
        assert_eq!(
            file.blake3,
            ExportArtifactFile::from_staged_file(&file.path, &file.path, None)
                .unwrap()
                .blake3
        );
        assert!(artifact.durable);
        service.shutdown().unwrap();
    }
}

#[cfg(test)]
mod export_warning_classification_tests {
    use super::*;

    fn audit_snapshot() -> crate::RenderAuditSnapshot {
        let latency_plan_bytes = br#"{"version":1}"#.to_vec();
        crate::RenderAuditSnapshot {
            generation: 9,
            sample_rate: 48_000,
            endpoint_lag_frames: Some(0),
            latency_plan_hash: blake3::hash(&latency_plan_bytes).to_hex().to_string(),
            latency_plan_bytes,
            nonfinite_samples_before_sanitization: Some(4),
            missing_plugins: 0,
            plugin_fallback_blocks: Some(2),
            dropped_events: Some(0),
        }
    }

    #[test]
    fn strict_render_audit_requires_complete_stable_zero_delta_observations() {
        type RejectedAuditMutation = (
            &'static str,
            fn(&mut crate::RenderAuditSnapshot, &mut crate::RenderAuditSnapshot),
        );

        let baseline = audit_snapshot();
        let evidence = checked_render_audit(baseline.clone(), baseline, 9, 48_000, 0).unwrap();
        assert_eq!(evidence.non_finite_delta, 0);
        assert_eq!(evidence.fallback_delta, 0);
        assert_eq!(evidence.dropped_events_delta, 0);

        let rejected: [RejectedAuditMutation; 12] = [
            ("unknown nonfinite", |before, _| {
                before.nonfinite_samples_before_sanitization = None
            }),
            ("unknown fallback", |_, after| {
                after.plugin_fallback_blocks = None
            }),
            ("unknown events", |_, after| after.dropped_events = None),
            ("missing plugin", |_, after| after.missing_plugins = 1),
            ("nonfinite delta", |_, after| {
                after.nonfinite_samples_before_sanitization = Some(5)
            }),
            ("fallback delta", |_, after| {
                after.plugin_fallback_blocks = Some(3)
            }),
            ("event delta", |_, after| after.dropped_events = Some(1)),
            ("counter rollback", |_, after| {
                after.plugin_fallback_blocks = Some(1)
            }),
            ("plan bytes changed", |_, after| {
                after.latency_plan_bytes = br#"{"version":2}"#.to_vec();
                after.latency_plan_hash =
                    blake3::hash(&after.latency_plan_bytes).to_hex().to_string();
            }),
            ("generation changed", |_, after| after.generation += 1),
            ("sample rate changed", |_, after| after.sample_rate = 44_100),
            ("latency request mismatch", |_, after| {
                after.endpoint_lag_frames = Some(1)
            }),
        ];
        for (name, mutate) in rejected {
            let mut before = audit_snapshot();
            let mut after = audit_snapshot();
            mutate(&mut before, &mut after);
            assert!(
                checked_render_audit(before, after, 9, 48_000, 0).is_err(),
                "{name} must fail strict audit"
            );
        }
    }

    #[test]
    fn offline_au_mode_fallback_alone_does_not_degrade_export() {
        let instance_id = InstanceId::from_uuid(uuid::Uuid::new_v4());
        for code in [
            "plugin_offline_render_unsupported",
            "plugin_offline_render_mode_unverified",
        ] {
            let classified =
                classify_export_warnings(&[crate::GraphCompileWarning { code, instance_id }]);
            assert!(classified.warnings.is_empty(), "{code}");
            assert_eq!(
                classified.readiness_notes,
                [format!("{code}:{}", instance_id.as_uuid())]
            );
        }
    }

    #[test]
    fn readiness_uncertainty_is_a_note_while_real_fidelity_warnings_remain_degraded() {
        let instance_id = float_core::InstanceId::from_uuid(uuid::Uuid::from_u128(0x1234));
        let classified = classify_export_warnings(&[
            crate::GraphCompileWarning {
                code: "plugin_load_readiness_unverified",
                instance_id,
            },
            crate::GraphCompileWarning {
                code: "plugin_bypassed",
                instance_id,
            },
        ]);

        assert_eq!(classified.readiness_notes.len(), 1);
        assert!(classified.readiness_notes[0].starts_with("plugin_load_readiness_unverified:"));
        assert_eq!(classified.warnings.len(), 1);
        assert!(classified.warnings[0].starts_with("plugin_bypassed:"));
        assert!(
            !classified.warnings.is_empty(),
            "actual fidelity warnings stay degraded"
        );
    }
}

#[cfg(test)]
mod peak_query_channel_count_tests {
    use super::*;

    #[test]
    fn peak_query_reports_source_channel_count_for_mono_and_stereo_media() {
        let sample_rate = 48_000;
        let project = Project::new(
            float_core::ProjectMeta::new(
                1,
                float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x901)),
                sample_rate,
                float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
                float_core::TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        for (seed, channels) in [(0x902, 1_u16), (0x903, 2_u16)] {
            let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(seed));
            let media = PlaybackMedia::from([(
                media_id,
                float_media::MediaBuffer::new(
                    Arc::<[f32]>::from(vec![0.25; 8 * usize::from(channels)]),
                    channels,
                    sample_rate,
                )
                .unwrap(),
            )]);
            let service = EngineService::new(CommandBus::new(project.clone()), media, 16).unwrap();
            let result = service
                .query_peaks_with_coverage(media_id, 0, 0, 8, 2)
                .unwrap();
            assert_eq!(result.channels, channels);
            service.shutdown().unwrap();
        }
    }
}

#[cfg(test)]
mod live_midi_reset_service_tests {
    use super::*;

    #[test]
    fn service_thread_forwards_live_midi_reset_to_current_graph() {
        let sample_rate = 48_000;
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x911));
        let mut effect = float_core::EffectInstance::new(
            InstanceId::from_uuid(uuid::Uuid::from_u128(0x912)),
            float_core::PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.synth".into(),
            },
            "Synth",
            0,
        );
        effect.set_param("gain_db".into(), 0.0);
        let track = float_core::Track::from_parts(
            track_id,
            float_core::TrackKind::Midi,
            "Live MIDI",
            Vec::new(),
            vec![effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            float_core::ProjectMeta::new(
                1,
                float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0x910)),
                sample_rate,
                float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
                float_core::TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let engine =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let (service, processor) = EngineServiceThread::spawn(engine).unwrap();

        service.release_live_midi(track_id).unwrap();

        drop(processor);
        service.shutdown().unwrap();
    }
}

#[cfg(test)]
mod offline_graph_cache_tests {
    use super::*;

    #[test]
    fn review_native_gain_keeps_its_realtime_parameter_address() {
        let (_project, graph, instance) = delayed_foreign_graph();
        assert_eq!(
            graph.queued_parameter_target(instance, "gain"),
            Some(RtPluginParameter::Vst3ParamId(0))
        );
    }

    fn delayed_foreign_graph() -> (Project, CompiledGraph, InstanceId) {
        delayed_foreign_graph_with_compiler(&GraphCompiler::new())
    }

    fn delayed_foreign_graph_with_compiler(
        compiler: &GraphCompiler,
    ) -> (Project, CompiledGraph, InstanceId) {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let mut effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Async sample loader stand-in",
            0,
        );
        effect.set_param("gain".into(), 0.0);
        let project = Project::new(
            empty_project().meta().clone(),
            vec![held_note_track(effect)],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let graph = compiler
            .compile(&project, &PlaybackMedia::new(), 1)
            .unwrap();
        (project, graph, instance)
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires Apple Lowpass and FLOAT_PLUGIN_HOST"]
    fn retiring_au_preserves_only_missing_overrides_across_undo() {
        let dir = tempfile::tempdir().unwrap();
        let (project, instance) = offline_test_au_project("aufx:lpas:appl");
        let track = project.tracks()[0].id();
        let mut bus = CommandBus::new(project);
        let set = |key: &str, value| {
            Command::SetEffectParam(float_core::SetEffectParam {
                instance,
                param_id: key.into(),
                value,
            })
        };
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        bus.apply_batch(
            Batch::new(
                "Old settings",
                vec![set("0", 400.0), set("4294967294", 0.4)],
            ),
            service_user_context(0, policy.clone()),
        )
        .unwrap();
        let mut service = EngineService::new_with_compiler(
            bus,
            PlaybackMedia::new(),
            16,
            GraphCompiler::with_project_dir(dir.path())
                .with_semantic_music_making_profile()
                .with_max_block_frames(128),
            true,
        )
        .unwrap();
        let mut rt = service.take_rt_processor().unwrap();
        let mut settle = || {
            for _ in 0..20 {
                rt.process(&mut [0.0; 256]);
                thread::sleep(Duration::from_millis(4));
            }
        };
        settle();
        let remove = Command::RemoveEffect(float_core::RemoveEffect { track, instance });
        service
            .apply_batch(
                Batch::new("Remove", vec![remove]),
                service_user_context(1, policy.clone()),
            )
            .unwrap();
        for redo in [false, true] {
            if redo {
                service.redo(&policy, false).unwrap();
            }
            settle();
            assert!(service.project().tracks()[0].chain().is_empty());
            service.undo(&policy, false).unwrap();
            settle();
            let editor = service.runtime.native_plugin_editor(instance).unwrap();
            assert_eq!(editor.read_parameter(0).unwrap(), 400.0);
            let params = service.project().tracks()[0].chain()[0].params();
            assert!(!params.contains_key("0"));
            assert_eq!(params.get("4294967294"), Some(&0.4));
        }
    }

    fn held_note_track(effect: float_core::EffectInstance) -> float_core::Track {
        let len = float_core::BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap();
        let clip = float_core::Clip::new(
            float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
            float_core::ClipPlacement::Musical {
                start: float_core::BeatTick::ZERO,
            },
            float_core::ClipExtent::Musical { len },
            float_core::ClipContent::Midi(float_core::MidiClipContent {
                notes: vec![float_core::Note::new(
                    float_core::BeatTick::ZERO,
                    len,
                    60,
                    100,
                )],
                events: Vec::new(),
                local_start: float_core::BeatTick::ZERO,
                local_len: len,
            }),
            float_core::ClipFades::default(),
            float_core::Db::UNITY,
        )
        .unwrap();
        float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Midi,
            "Async loader",
            vec![clip],
            vec![effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        )
    }

    fn missing_plugin_project(mute: bool) -> (Project, InstanceId) {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        // The compiler refuses this identifier, like a VST3 whose bundle is gone.
        let effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain".into(),
            },
            "Missing synth",
            0,
        );
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Midi,
            "Keys",
            Vec::new(),
            vec![effect],
            Vec::new(),
            float_core::TrackMixState {
                mute,
                ..float_core::TrackMixState::default()
            },
        );
        let project = Project::new(
            empty_project().meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        (project, instance)
    }

    #[test]
    fn strict_export_rejects_missing_plugin_without_publishing_audio() {
        let (project, _) = missing_plugin_project(false);
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("strict.wav");
        let (sender, receiver) = mpsc::channel();
        service
            .export_audio_strict(
                ExportConfig {
                    output_path: output.clone(),
                    target_hz: 48_000,
                    bits_per_sample: 24,
                    range_kind: "all".into(),
                    is_stem: false,
                    tail_seconds: 0.0,
                },
                None,
                Box::new(move |progress| {
                    if progress.done {
                        let _ = sender.send(progress);
                    }
                }),
            )
            .unwrap();
        let terminal = receiver.recv_timeout(Duration::from_secs(20)).unwrap();
        assert!(
            terminal
                .error
                .as_deref()
                .is_some_and(|error| { error.contains("export_plugins_unavailable") })
        );
        assert!(!output.exists());
        service.shutdown().unwrap();
    }

    #[test]
    fn strict_export_validates_manifest_before_publishing_completed_wav() {
        let base = empty_project();
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x9_10f));
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x9_110)),
            float_core::TrackKind::Audio,
            "Strict audio fixture",
            vec![
                float_core::Clip::new(
                    float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0x9_111)),
                    float_core::ClipPlacement::Absolute {
                        start: float_core::SampleTime::ZERO,
                    },
                    float_core::ClipExtent::samples(128).unwrap(),
                    float_core::ClipContent::Audio(
                        float_core::AudioClipContent::new(
                            media_id,
                            float_core::SampleTime::ZERO,
                            128,
                            float_core::StretchMode::None,
                        )
                        .unwrap(),
                    ),
                    float_core::ClipFades::default(),
                    float_core::Db::UNITY,
                )
                .unwrap(),
            ],
            Vec::new(),
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            vec![float_core::MediaAsset::new(
                media_id,
                None,
                "media/strict.wav",
                "fixture-asset-hash",
                float_core::MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new(
                Arc::<[f32]>::from(vec![0.25; 128]),
                1,
                project.meta().sample_rate(),
            )
            .unwrap(),
        )]);
        let service = EngineService::new(CommandBus::new(project), media, 16).unwrap();
        let (service, runtime) = EngineServiceThread::spawn(service).unwrap();
        let retained_root = std::env::var_os("FLOAT_AUDIO_V2_STRICT_EVIDENCE_DIR");
        let directory = if let Some(root) = retained_root.as_ref() {
            let root = PathBuf::from(root);
            std::fs::create_dir_all(&root).unwrap();
            tempfile::Builder::new()
                .prefix("strict-export-")
                .tempdir_in(root)
                .unwrap()
        } else {
            tempfile::tempdir().unwrap()
        };
        let output = directory.path().join("strict-success.wav");
        let (sender, receiver) = mpsc::channel();
        service
            .export_audio_strict(
                ExportConfig {
                    output_path: output.clone(),
                    target_hz: 48_000,
                    bits_per_sample: 24,
                    range_kind: "all".into(),
                    is_stem: false,
                    tail_seconds: 0.0,
                },
                None,
                Box::new(move |progress| {
                    if progress.done {
                        let _ = sender.send(progress);
                    }
                }),
            )
            .unwrap();
        let terminal = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(terminal.error.is_none(), "{:?}", terminal.error);
        assert!(
            output.exists(),
            "publication follows strict completion validation"
        );
        let artifact = terminal.artifact.unwrap();
        assert!(artifact.durable);
        assert_eq!(artifact.strict_manifests.len(), 1);
        let strict = &artifact.strict_manifests[0];
        assert_eq!(artifact.files.len(), 1);
        assert_eq!(strict.path, artifact.files[0].path);
        assert_eq!(
            strict.processed_project_frames,
            strict.written_project_frames
        );
        assert_eq!(strict.written_project_frames, 128);
        assert_eq!(artifact.selected_start_sample, 0);
        assert_eq!(artifact.selected_end_sample, 128);
        assert_eq!(artifact.rendered_end_sample, 128);
        assert_eq!(artifact.tail_samples, 0);
        assert_eq!(artifact.rendered_project_frames, 128);
        assert_eq!(artifact.render_revision, strict.manifest.project_revision);
        assert_eq!(strict.manifest.range_start, 0);
        assert_eq!(strict.manifest.range_end, 128);
        assert_eq!(strict.manifest.output_frames, 128);
        assert_eq!(strict.processed_project_frames, 128);
        assert_eq!(strict.written_project_frames, 128);
        assert!(strict.manifest.fallback_intervals.is_empty());
        assert_eq!(strict.manifest.dropped_events, 0);
        assert!(!strict.manifest.event_loss);
        assert_eq!(strict.manifest.non_finite_samples, 0);
        assert_eq!(strict.manifest.plugin_underruns, 0);
        let samples = [0.25_f32; 128];
        let mut media_hasher = blake3::Hasher::new();
        for sample in samples {
            media_hasher.update(&sample.to_le_bytes());
        }
        let expected_media_digest = format!(
            "{}:playback_blake3:{}",
            media_id.as_uuid(),
            media_hasher.finalize().to_hex()
        );
        assert_eq!(strict.manifest.media_hashes, vec![expected_media_digest]);
        assert!(strict.manifest.plugins.is_empty());
        let audit_plan_bytes =
            strict.manifest.provenance["render_audit_latency_plan_bytes"].as_bytes();
        let audit_plan_hash = format!("blake3:{}", blake3::hash(audit_plan_bytes).to_hex());
        assert_eq!(strict.manifest.plan_hash, audit_plan_hash);
        assert_eq!(strict.manifest.latency_plan_hash, audit_plan_hash);
        assert_eq!(
            strict.manifest.provenance["plan_hash_basis"],
            "compiled_graph_latency_plan_bytes_v1"
        );
        let audit_before: serde_json::Value =
            serde_json::from_str(&strict.manifest.provenance["render_audit_before"]).unwrap();
        let audit_after: serde_json::Value =
            serde_json::from_str(&strict.manifest.provenance["render_audit_after"]).unwrap();
        assert_eq!(audit_before["generation"], audit_after["generation"]);
        assert_eq!(
            audit_after["generation"].as_u64().unwrap().to_string(),
            strict.manifest.provenance["render_audit_generation"].as_str()
        );
        assert_eq!(audit_after["sample_rate"], 48_000);
        assert_eq!(audit_after["endpoint_lag_frames"], 0);
        assert_eq!(
            audit_before["latency_plan_bytes"],
            audit_after["latency_plan_bytes"]
        );
        assert_eq!(
            strict.manifest.provenance["render_audit_non_finite_delta"],
            "0"
        );
        assert_eq!(
            strict.manifest.provenance["render_audit_fallback_delta"],
            "0"
        );
        assert_eq!(
            strict.manifest.provenance["render_audit_dropped_events_delta"],
            "0"
        );
        assert_eq!(strict.manifest.completion_status, "completed");
        let manifest_path = artifact.manifest_path.as_ref().unwrap();
        let persisted: ExportArtifactProvenance =
            serde_json::from_slice(&std::fs::read(manifest_path).unwrap()).unwrap();
        assert_eq!(persisted.render_revision, artifact.render_revision);
        assert_eq!(persisted.strict_manifests.len(), 1);
        assert_eq!(persisted.files.len(), 1);
        let persisted_strict = &persisted.strict_manifests[0];
        assert_eq!(persisted_strict, strict);
        crate::validate_completion(
            &persisted_strict.manifest,
            persisted_strict.written_project_frames,
        )
        .unwrap();
        let mut output_file = std::fs::File::open(&output).unwrap();
        let mut output_bytes = Vec::new();
        output_file.read_to_end(&mut output_bytes).unwrap();
        let actual_output_digest = format!("blake3:{}", blake3::hash(&output_bytes).to_hex());
        assert_eq!(
            persisted_strict.manifest.output_hash.as_deref(),
            Some(actual_output_digest.as_str())
        );
        assert_eq!(
            format!("blake3:{}", persisted.files[0].blake3),
            actual_output_digest
        );
        assert_eq!(persisted.files[0].byte_length, output_bytes.len() as u64);
        let reader = hound::WavReader::open(&output).unwrap();
        let spec = reader.spec();
        assert_eq!(spec.channels, 2);
        assert_eq!(spec.sample_rate, 48_000);
        assert_eq!(reader.duration(), 128);
        assert!(
            reader
                .into_samples::<i32>()
                .any(|sample| sample.unwrap() != 0)
        );
        if retained_root.is_some() {
            eprintln!("strict export evidence output: {}", output.display());
            eprintln!(
                "strict export evidence manifest: {}",
                manifest_path.display()
            );
            let _ = directory.keep();
        }
        drop(runtime);
        service.shutdown().unwrap();
    }

    fn export_once(
        project: &Project,
        output_path: &Path,
    ) -> Result<Vec<String>, EngineServiceError> {
        export_once_with_target(project, output_path, None)
    }

    fn export_once_with_target(
        project: &Project,
        output_path: &Path,
        target: Option<TrackId>,
    ) -> Result<Vec<String>, EngineServiceError> {
        let compiler = GraphCompiler::new();
        let media = PlaybackMedia::new();
        let cache = Mutex::new(None);
        let config = ExportConfig {
            output_path: output_path.to_owned(),
            target_hz: project.meta().sample_rate(),
            bits_per_sample: 24,
            range_kind: "all".to_owned(),
            is_stem: false,
            tail_seconds: 0.0,
        };
        render_export_graph(
            &cache,
            &compiler,
            project,
            &media,
            1,
            export_render_request(0, 512, 0).unwrap(),
            &config,
            output_path,
            0.0,
            1.0,
            None,
            target,
            &|_| {},
            &AtomicBool::new(false),
        )
        .map(|warnings| warnings.warnings)
    }

    #[test]
    fn export_blockers_follow_solo_and_pre_fader_routes() {
        let track = |name: &str, kind, solo, mute| {
            float_core::Track::from_parts(
                TrackId::from_uuid(uuid::Uuid::new_v4()),
                kind,
                name,
                Vec::new(),
                Vec::new(),
                Vec::new(),
                float_core::TrackMixState {
                    solo,
                    mute,
                    ..float_core::TrackMixState::default()
                },
            )
        };
        let project_with = |tracks: Vec<float_core::Track>, sends| {
            Project::new(
                empty_project().meta().clone(),
                tracks,
                float_core::MixerState::with_sends(None, sends),
                Vec::new(),
            )
            .unwrap()
        };
        let soloed = track("Lead", float_core::TrackKind::Midi, true, false);
        let other = track("Pad", float_core::TrackKind::Midi, false, false);
        let bus = track("Verb", float_core::TrackKind::Bus, false, false);
        let plain = project_with(vec![soloed.clone(), other.clone(), bus.clone()], Vec::new());
        assert!(crate::graph::track_reaches_output(
            &plain,
            &plain.tracks()[0]
        ));
        assert!(
            !crate::graph::track_reaches_output(&plain, &plain.tracks()[1]),
            "silenced by solo"
        );
        assert!(
            crate::graph::track_reaches_output(&plain, &plain.tracks()[2]),
            "buses stay audible"
        );
        let muted_bus = project_with(
            vec![track("Verb", float_core::TrackKind::Bus, false, true)],
            Vec::new(),
        );
        assert!(
            !crate::graph::track_reaches_output(&muted_bus, &muted_bus.tracks()[0]),
            "a muted bus is silent"
        );

        let send = |pre_fader| float_core::SendRoute {
            source: other.id(),
            destination: bus.id(),
            gain: float_core::Db::UNITY,
            enabled: true,
            pre_fader,
            source_output: None,
            destination_input: None,
        };
        let routed = project_with(
            vec![soloed.clone(), other.clone(), bus.clone()],
            vec![send(true)],
        );
        assert!(
            crate::graph::track_reaches_output(&routed, &routed.tracks()[1]),
            "pre-fader send"
        );
        let post_send = send(false);
        let post = project_with(vec![soloed, other, bus], vec![post_send]);
        assert!(
            !crate::graph::track_reaches_output(&post, &post.tracks()[1]),
            "post-fader send is silenced"
        );
    }

    fn empty_export_track(name: &str, kind: float_core::TrackKind) -> float_core::Track {
        float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            kind,
            name,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            float_core::TrackMixState::default(),
        )
    }

    #[test]
    fn bus_stem_blockers_follow_only_selected_return_and_master() {
        let (missing, instance) = missing_plugin_project(false);
        let source = missing.tracks()[0].clone();
        let bus = empty_export_track("Selected", float_core::TrackKind::Bus);
        let other_bus = empty_export_track("Unrelated", float_core::TrackKind::Bus);
        let output_dir = tempfile::tempdir().unwrap();
        let output = output_dir.path().join("stem.wav");
        for (destination, expected_blocker) in [(other_bus.id(), false), (bus.id(), true)] {
            let project = Project::new(
                missing.meta().clone(),
                vec![source.clone(), bus.clone(), other_bus.clone()],
                float_core::MixerState::with_sends(
                    None,
                    vec![float_core::SendRoute {
                        source: source.id(),
                        destination,
                        gain: float_core::Db::UNITY,
                        enabled: true,
                        pre_fader: false,
                        source_output: None,
                        destination_input: None,
                    }],
                ),
                Vec::new(),
            )
            .unwrap();
            let result = export_once_with_target(&project, &output, Some(bus.id()));
            if expected_blocker {
                assert!(matches!(result,
                    Err(EngineServiceError::ExportPluginsUnavailable(plugins))
                        if plugins.len() == 1 && plugins[0].instance == instance));
            } else {
                result.unwrap();
                assert!(output.exists());
                std::fs::remove_file(&output).unwrap();
            }
        }
        // The master processes a bus stem even without a send from that bus.
        let master = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Master,
            "Master",
            Vec::new(),
            source.chain().to_vec(),
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            missing.meta().clone(),
            vec![bus.clone(), master],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        assert!(
            matches!(export_once_with_target(&project, &output, Some(bus.id())),
            Err(EngineServiceError::ExportPluginsUnavailable(plugins))
                if plugins.len() == 1 && plugins[0].instance == instance)
        );
        assert!(!output.exists());
    }

    #[test]
    fn bus_stem_reachability_obeys_mute_pre_fader_and_plugin_bus_routes() {
        let (missing, instance) = missing_plugin_project(true);
        let source = missing.tracks()[0].clone();
        let mut bridge = empty_export_track("Bridge", float_core::TrackKind::Bus);
        let bus = empty_export_track("Selected", float_core::TrackKind::Bus);
        let route = |source, destination, pre_fader, source_output| float_core::SendRoute {
            source,
            destination,
            pre_fader,
            source_output,
            gain: float_core::Db::UNITY,
            enabled: true,
            destination_input: None,
        };
        for (pre_fader, plugin_output, expected) in [
            (false, false, false),
            (true, false, true),
            (false, true, true),
        ] {
            let project = Project::new(
                missing.meta().clone(),
                vec![source.clone(), bridge.clone(), bus.clone()],
                float_core::MixerState::with_sends(
                    None,
                    vec![
                        route(
                            source.id(),
                            bridge.id(),
                            pre_fader,
                            plugin_output.then_some(float_core::PluginBusPort { instance, bus: 0 }),
                        ),
                        route(bridge.id(), bus.id(), false, None),
                    ],
                ),
                Vec::new(),
            )
            .unwrap();
            assert_eq!(
                crate::graph::track_reaches_output_target(&project, &source, Some(bus.id())),
                expected
            );
        }
        bridge.set_mute(true);
        for (pre_fader, expected) in [(false, false), (true, true)] {
            let project = Project::new(
                missing.meta().clone(),
                vec![source.clone(), bridge.clone(), bus.clone()],
                float_core::MixerState::with_sends(
                    None,
                    vec![
                        route(source.id(), bridge.id(), true, None),
                        route(bridge.id(), bus.id(), pre_fader, None),
                    ],
                ),
                Vec::new(),
            )
            .unwrap();
            assert_eq!(
                crate::graph::track_reaches_output_target(&project, &source, Some(bus.id())),
                expected
            );
        }
        // Plug-in input routes can enter an Audio/MIDI chain before its fader.
        let destination = empty_export_track("Sidechain", float_core::TrackKind::Audio);
        let mut input_route = route(source.id(), destination.id(), true, None);
        input_route.destination_input = Some(float_core::PluginBusPort { instance, bus: 1 });
        let project = Project::new(
            missing.meta().clone(),
            vec![source.clone(), destination.clone(), bus.clone()],
            float_core::MixerState::with_sends(
                None,
                vec![input_route, route(destination.id(), bus.id(), false, None)],
            ),
            Vec::new(),
        )
        .unwrap();
        assert!(crate::graph::track_reaches_output_target(
            &project,
            &source,
            Some(bus.id())
        ));
    }

    #[test]
    fn bus_stem_ignores_processing_failure_on_unrelated_branch() {
        let (original, _, instance) = delayed_foreign_graph();
        let source = original.tracks()[0].clone();
        let bus = empty_export_track("Selected", float_core::TrackKind::Bus);
        for connected in [false, true] {
            let sends = if connected {
                vec![float_core::SendRoute {
                    source: source.id(),
                    destination: bus.id(),
                    gain: float_core::Db::UNITY,
                    enabled: true,
                    pre_fader: false,
                    source_output: None,
                    destination_input: None,
                }]
            } else {
                Vec::new()
            };
            let project = Project::new(
                original.meta().clone(),
                vec![source.clone(), bus.clone()],
                float_core::MixerState::with_sends(None, sends),
                Vec::new(),
            )
            .unwrap();
            let graph = GraphCompiler::new()
                .compile(&project, &PlaybackMedia::new(), 1)
                .unwrap();
            graph.start_processing();
            graph
                .native_plugin_editor(instance)
                .unwrap()
                .chain
                .mark_unhealthy();
            let target = graph.output_index_for_track(bus.id()).unwrap();
            let preparation = prepare_offline_processors(
                &graph,
                &mut Vec::new(),
                project.meta().sample_rate(),
                Duration::from_millis(20),
                &AtomicBool::new(false),
                Some(target),
                &mut Duration::from_secs(5),
            );
            if connected {
                assert!(matches!(preparation,
                    Err(EngineServiceError::OfflinePluginNotReady(failed)) if failed == instance));
            } else {
                assert!(preparation.unwrap().is_empty());
            }
            let result =
                graph.render_offline_block_checked_with_target(0, &mut [0.0; 512], Some(target));
            graph.stop_processing();
            if connected {
                assert_eq!(
                    result,
                    Err(crate::graph::GraphRenderFailure::Processor(instance))
                );
            } else {
                assert_eq!(result, Ok(()));
            }
        }
    }

    #[test]
    fn source_stem_ignores_silent_unhealthy_plugins_but_keeps_pre_fader_failures() {
        let (original, _, instance) = delayed_foreign_graph();
        for (mute, solo_other, pre_fader, contributes) in [
            (true, false, None, false),
            (false, true, None, false),
            (true, false, Some(false), false),
            (true, false, Some(true), true),
            (false, true, Some(true), true),
        ] {
            let mut source = original.tracks()[0].clone();
            source.set_mute(mute);
            let mut selected = empty_export_track("Selected source", float_core::TrackKind::Midi);
            selected.set_solo(solo_other);
            let bus = empty_export_track("Return", float_core::TrackKind::Bus);
            let sends = pre_fader
                .map(|pre_fader| float_core::SendRoute {
                    source: source.id(),
                    destination: bus.id(),
                    gain: float_core::Db::UNITY,
                    enabled: true,
                    pre_fader,
                    source_output: None,
                    destination_input: None,
                })
                .into_iter()
                .collect();
            let project = Project::new(
                original.meta().clone(),
                vec![source.clone(), selected, bus],
                float_core::MixerState::with_sends(None, sends),
                Vec::new(),
            )
            .unwrap();
            assert_eq!(
                crate::graph::track_reaches_output_target(&project, &source, None),
                contributes
            );
            let compiler = GraphCompiler::new();
            let media = PlaybackMedia::new();
            let graph = compiler.compile(&project, &media, 1).unwrap();
            graph.start_processing();
            graph
                .native_plugin_editor(instance)
                .unwrap()
                .chain
                .mark_unhealthy();
            assert_eq!(
                graph.offline_processors(None).len(),
                usize::from(contributes)
            );
            let preparation = prepare_offline_processors(
                &graph,
                &mut Vec::new(),
                project.meta().sample_rate(),
                Duration::from_millis(20),
                &AtomicBool::new(false),
                None,
                &mut Duration::from_secs(5),
            );
            if contributes {
                assert!(matches!(preparation,
                    Err(EngineServiceError::OfflinePluginNotReady(failed)) if failed == instance));
            } else {
                assert!(preparation.unwrap().is_empty());
            }
            let rendered = graph.render_offline_block_checked(0, &mut [0.0; 512]);
            graph.stop_processing();
            assert_eq!(
                rendered,
                if contributes {
                    Err(crate::graph::GraphRenderFailure::Processor(instance))
                } else {
                    Ok(())
                }
            );
            if !contributes {
                // Exercise the cached-graph pre-prepare health path as source stems
                // and previews do. The silent unhealthy child must not cause its
                // 30-second OfflinePluginNotReady timeout.
                let cache = Mutex::new(Some(OfflineGraphCache {
                    project: project.clone(),
                    media_signature: playback_media_signature(&media),
                    max_block_frames: compiler.max_block_frames(),
                    graph,
                    prepared: Vec::new(),
                }));
                with_offline_graph(&cache, &compiler, &project, &media, 1, |graph| {
                    assert!(graph.offline_processors(None).is_empty());
                    Ok(())
                })
                .unwrap();
            }
        }
    }

    #[test]
    fn stem_publication_success_and_failure_preserve_existing_files() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("export.wav");
        let existing = dir.path().join("existing.wav");
        let added = dir.path().join("added.wav");
        let later = dir.path().join("later.wav");
        std::fs::write(&existing, b"original").unwrap();
        std::fs::write(&later, b"later original").unwrap();
        {
            let mut publication = StemExportPublication::new(&output).unwrap();
            let staged = publication.stage(existing.clone());
            std::fs::write(staged, b"replacement").unwrap();
            let staged = publication.stage(added.clone());
            std::fs::write(staged, b"new stem").unwrap();
            // Fail after two publications and after moving the third old
            // output aside. Every original must be restored by Drop.
            publication.stage(later.clone());
            assert!(publication.publish(&AtomicBool::new(false)).is_err());
        }
        assert_eq!(std::fs::read(&existing).unwrap(), b"original");
        assert_eq!(std::fs::read(&later).unwrap(), b"later original");
        assert!(!added.exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
        {
            let mut publication = StemExportPublication::new(&output).unwrap();
            let staged = publication.stage(existing.clone());
            std::fs::write(staged, b"replacement").unwrap();
            let staged = publication.stage(added.clone());
            std::fs::write(staged, b"new stem").unwrap();
            publication.publish(&AtomicBool::new(false)).unwrap();
        }
        assert_eq!(std::fs::read(&existing).unwrap(), b"replacement");
        assert_eq!(std::fs::read(&added).unwrap(), b"new stem");
        assert_eq!(std::fs::read(&later).unwrap(), b"later original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }

    #[test]
    fn stem_staging_keeps_the_destination_audio_extension() {
        let dir = tempfile::tempdir().unwrap();
        let mut publication = StemExportPublication::new(&dir.path().join("stems.flac")).unwrap();
        let staged = publication.stage(dir.path().join("track.mp3"));
        assert_eq!(
            staged.extension().and_then(|value| value.to_str()),
            Some("mp3")
        );
        let extensionless = publication.stage(dir.path().join("legacy-stem"));
        assert_eq!(
            extensionless.extension().and_then(|value| value.to_str()),
            Some("wav")
        );
    }

    #[test]
    fn stem_publication_unsupported_hard_links_leave_outputs_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("existing.wav");
        let later = dir.path().join("later.wav");
        std::fs::write(&existing, b"original").unwrap();
        std::fs::write(&later, b"later original").unwrap();
        let owned_directory;
        {
            let mut publication =
                StemExportPublication::new(&dir.path().join("export.wav")).unwrap();
            owned_directory = publication.directory.clone();
            let first_staged = publication.stage(existing.clone());
            std::fs::write(&first_staged, b"replacement").unwrap();
            std::fs::write(publication.stage(later.clone()), b"later replacement").unwrap();
            let mut checked = false;
            let result = publication.publish_with_support_check(
                &AtomicBool::new(false),
                |_| panic!("unsupported filesystem must not publish a file"),
                |staged, probe| {
                    checked = true;
                    assert_eq!(staged, first_staged);
                    assert_eq!(probe.parent(), Some(owned_directory.as_path()));
                    assert_eq!(std::fs::read(&existing).unwrap(), b"original");
                    assert_eq!(std::fs::read(&later).unwrap(), b"later original");
                    Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "hard links unavailable",
                    ))
                },
            );
            assert!(checked);
            assert!(matches!(
                &result,
                Err(EngineServiceError::ExportPublication(_))
            ));
            assert_eq!(
                result.unwrap_err().to_string(),
                "stem export files could not be published"
            );
            assert!(
                publication
                    .files
                    .iter()
                    .all(|file| !file.published && file.backup.is_none())
            );
            assert_eq!(std::fs::read(&first_staged).unwrap(), b"replacement");
            assert_eq!(std::fs::read(&existing).unwrap(), b"original");
            assert_eq!(std::fs::read(&later).unwrap(), b"later original");
        }
        assert!(
            !owned_directory.exists(),
            "only the owned staging directory is cleaned up"
        );
        assert_eq!(std::fs::read(&existing).unwrap(), b"original");
        assert_eq!(std::fs::read(&later).unwrap(), b"later original");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn stem_publication_rollback_preserves_another_writers_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let destination = dir.path().join("first.wav");
        std::fs::write(&destination, b"original").unwrap();
        let owned_directory;
        let failure_text;
        let recovery_id;
        {
            let mut publication =
                StemExportPublication::new(&dir.path().join("export.wav")).unwrap();
            owned_directory = publication.directory.clone();
            let staged = publication.stage(destination.clone());
            std::fs::write(staged, b"new stem").unwrap();
            publication.stage(dir.path().join("later.wav"));
            let replacement = dir.path().join("another-writer.tmp");
            assert!(
                publication
                    .publish_with(&AtomicBool::new(false), |index| {
                        if index == 0 {
                            std::fs::write(&replacement, b"another writer").unwrap();
                            std::fs::rename(&replacement, &destination).unwrap();
                        }
                    })
                    .is_err()
            );
            let error = publication.rollback_after_failure(EngineServiceError::ExportPublication(
                std::io::Error::other("manifest persistence failed"),
            ));
            failure_text = error.to_string();
            let EngineServiceError::ExportRollbackIncomplete {
                recovery_id: id, ..
            } = error
            else {
                panic!("rollback failure must be attached to the export error");
            };
            recovery_id = id;
        }
        assert_eq!(std::fs::read(&destination).unwrap(), b"another writer");
        assert_eq!(
            std::fs::read(owned_directory.join("backup-0")).unwrap(),
            b"original"
        );
        assert!(failure_text.contains("rollback incomplete"));
        assert!(failure_text.contains("recovery id"));
        assert!(
            owned_directory
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains(&recovery_id)
        );
        assert!(!failure_text.contains(dir.path().to_str().unwrap()));
        assert!(!dir.path().join("later.wav").exists());
    }

    #[test]
    fn stem_publication_cancellation_between_files_rolls_back() {
        for cancelled_after in [0, 1] {
            let dir = tempfile::tempdir().unwrap();
            let existing = dir.path().join("existing.wav");
            let added = dir.path().join("added.wav");
            std::fs::write(&existing, b"original").unwrap();
            let cancelled = AtomicBool::new(false);
            {
                let mut publication =
                    StemExportPublication::new(&dir.path().join("export.wav")).unwrap();
                std::fs::write(publication.stage(existing.clone()), b"replacement").unwrap();
                std::fs::write(publication.stage(added.clone()), b"new stem").unwrap();
                assert!(matches!(
                    publication.publish_with(&cancelled, |index| {
                        if index == cancelled_after {
                            cancelled.store(true, Ordering::Release);
                        }
                    }),
                    Err(EngineServiceError::ExportCancelled)
                ));
            }
            assert_eq!(std::fs::read(existing).unwrap(), b"original");
            assert!(!added.exists());
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn actual_stem_export_cancellation_preserves_existing_outputs() {
        let project = Project::new(
            empty_project().meta().clone(),
            vec![
                empty_export_track("First", float_core::TrackKind::Midi),
                empty_export_track("Second", float_core::TrackKind::Midi),
            ],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let project_name = dir.path().file_name().unwrap().to_str().unwrap();
        let first_output = dir.path().join(format!("{project_name}_First_0.wav"));
        std::fs::write(&first_output, b"existing first stem").unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        assert!(service.runtime.transport().set_loop(true, 0, 512));
        let config = |is_stem| ExportConfig {
            output_path: dir.path().join("export.wav"),
            target_hz: 48_000,
            bits_per_sample: 24,
            range_kind: "loop".into(),
            is_stem,
            tail_seconds: 0.0,
        };
        let cancelled = Arc::clone(&service.export_cancel);
        let (sender, receiver) = mpsc::channel();
        service
            .export_audio(
                config(true),
                Box::new(move |progress| {
                    // Cancel at the first completed item regardless of scheduling order.
                    if progress.current_track.is_some() {
                        cancelled.store(true, Ordering::Release);
                    }
                    let _ = sender.send(progress);
                }),
            )
            .unwrap();
        let mut first_completed = false;
        loop {
            let progress = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
            if progress.current_track.is_some() && progress.progress == 0.5 {
                first_completed = true;
            }
            if progress.done {
                assert_eq!(progress.error.as_deref(), Some("audio export cancelled"));
                assert!(progress.artifact.unwrap().files.is_empty());
                break;
            }
        }
        assert!(first_completed);
        assert_eq!(
            std::fs::read(&first_output).unwrap(),
            b"existing first stem"
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);

        // The terminal notification must leave the session immediately reusable.
        service.render_current(0, 512).unwrap();
        for is_stem in [true, false] {
            let (sender, receiver) = mpsc::channel();
            service
                .export_audio(
                    config(is_stem),
                    Box::new(move |progress| {
                        if progress.done {
                            sender.send(progress).unwrap();
                        }
                    }),
                )
                .unwrap();
            let done = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
            assert_eq!(done.error, None);
            assert_eq!(
                done.artifact.unwrap().files.len(),
                if is_stem { 2 } else { 1 }
            );
        }
        assert!(std::fs::read(first_output).unwrap().starts_with(b"RIFF"));
        service.shutdown().unwrap();
    }

    #[test]
    fn completed_stem_provenance_maps_each_track_to_its_closed_file() {
        let first = empty_export_track("First", float_core::TrackKind::Midi);
        let second = empty_export_track("Second", float_core::TrackKind::Audio);
        let expected_ids = [first.id(), second.id()];
        let project = Project::new(
            empty_project().meta().clone(),
            vec![first, second],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        assert!(service.runtime.transport().set_loop(true, 0, 512));
        let (sender, receiver) = mpsc::channel();
        service
            .export_audio(
                ExportConfig {
                    output_path: dir.path().join("stems.wav"),
                    target_hz: 48_000,
                    bits_per_sample: 16,
                    range_kind: "loop".into(),
                    is_stem: true,
                    tail_seconds: 0.0,
                },
                Box::new(move |progress| {
                    let _ = sender.send(progress);
                }),
            )
            .unwrap();
        let completed = loop {
            let progress = receiver.recv_timeout(Duration::from_secs(30)).unwrap();
            if progress.done {
                break progress;
            }
        };
        assert!(completed.error.is_none());
        let artifact = completed.artifact.unwrap();
        assert_eq!(artifact.scope, ExportSignalScope::TrackStems);
        assert_eq!(artifact.files.len(), 2);
        assert_eq!(
            artifact
                .files
                .iter()
                .map(|file| file.track_id.unwrap())
                .collect::<Vec<_>>(),
            expected_ids
        );
        for file in &artifact.files {
            assert_eq!(
                file.byte_length,
                std::fs::metadata(&file.path).unwrap().len()
            );
            assert_eq!(
                file.blake3,
                ExportArtifactFile::from_staged_file(&file.path, &file.path, file.track_id)
                    .unwrap()
                    .blake3
            );
        }
        let manifest: ExportArtifactProvenance =
            serde_json::from_slice(&std::fs::read(artifact.manifest_path.unwrap()).unwrap())
                .unwrap();
        assert_eq!(manifest.files.len(), 2);
        service.shutdown().unwrap();
    }

    #[test]
    fn actual_stem_export_later_plugin_failure_leaves_no_completed_outputs() {
        let (missing, _) = missing_plugin_project(false);
        let first = empty_export_track("First", float_core::TrackKind::Midi);
        let project = Project::new(
            missing.meta().clone(),
            vec![first, missing.tracks()[0].clone()],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        for existing_first in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let project_name = dir.path().file_name().unwrap().to_str().unwrap();
            let first_output = dir.path().join(format!("{project_name}_First_0.wav"));
            if existing_first {
                std::fs::write(&first_output, b"existing first stem").unwrap();
            }
            let mut service =
                EngineService::new(CommandBus::new(project.clone()), PlaybackMedia::new(), 16)
                    .unwrap();
            assert!(service.runtime.transport().set_loop(true, 0, 512));
            let (progress_sender, progress_receiver) = mpsc::channel();
            service
                .export_audio(
                    ExportConfig {
                        output_path: dir.path().join("export.wav"),
                        target_hz: project.meta().sample_rate(),
                        bits_per_sample: 24,
                        range_kind: "loop".into(),
                        is_stem: true,
                        tail_seconds: 0.0,
                    },
                    Box::new(move |progress| {
                        let _ = progress_sender.send(progress);
                    }),
                )
                .unwrap();
            let mut first_completed = false;
            loop {
                let progress = progress_receiver
                    .recv_timeout(Duration::from_secs(30))
                    .unwrap();
                if progress.current_track.as_deref() == Some("First") && progress.progress > 0.0 {
                    first_completed = true;
                }
                if progress.done {
                    assert!(progress.artifact.as_ref().unwrap().files.is_empty());
                    assert!(
                        progress
                            .error
                            .unwrap()
                            .starts_with("export_plugins_unavailable:")
                    );
                    break;
                }
            }
            assert!(
                first_completed,
                "the first stem must finish before the later failure"
            );
            if existing_first {
                assert_eq!(
                    std::fs::read(&first_output).unwrap(),
                    b"existing first stem"
                );
            } else {
                assert!(!first_output.exists());
            }
            assert_eq!(
                std::fs::read_dir(dir.path()).unwrap().count(),
                usize::from(existing_first)
            );
            service.shutdown().unwrap();
        }
    }

    #[test]
    fn plugins_that_cannot_start_stop_the_export_before_writing() {
        let (project, instance) = missing_plugin_project(false);
        let output_dir = tempfile::tempdir().unwrap();
        let output_path = output_dir.path().join("mix.wav");
        let error = export_once(&project, &output_path).unwrap_err();
        let EngineServiceError::ExportPluginsUnavailable(plugins) = &error else {
            panic!("unexpected {error:?}");
        };
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].instance, instance);
        assert_eq!(plugins[0].track, "Keys");
        assert_eq!(plugins[0].reason, "plugin_unavailable");
        assert!(
            error
                .to_string()
                .starts_with("export_plugins_unavailable: \"Keys\" [")
        );
        assert!(error.to_string().contains(&instance.as_uuid().to_string()));
        assert!(!output_path.exists(), "nothing is written");

        // A muted track does not sound in the export, so it does not block it.
        let (muted, _) = missing_plugin_project(true);
        export_once(&muted, &output_path).unwrap();
        assert!(output_path.exists());
    }

    #[test]
    fn midrender_plugin_failure_fails_export_and_removes_partial_file() {
        let (project, graph, instance) = delayed_foreign_graph();
        let chain = graph.native_plugin_editor(instance).unwrap().chain;
        let compiler = GraphCompiler::new();
        let output_dir = tempfile::tempdir().unwrap();
        let output_path = output_dir.path().join("partial.wav");
        let media = PlaybackMedia::new();
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: playback_media_signature(&media),
            max_block_frames: compiler.max_block_frames(),
            graph,
            prepared: Vec::new(),
        }));
        let cancelled = AtomicBool::new(false);
        let config = ExportConfig {
            output_path: output_path.clone(),
            target_hz: project.meta().sample_rate(),
            bits_per_sample: 24,
            range_kind: "all".to_owned(),
            is_stem: false,
            tail_seconds: 0.0,
        };
        let result = render_export_graph(
            &cache,
            &compiler,
            &project,
            &media,
            1,
            export_render_request(0, 512, 0).unwrap(),
            &config,
            &output_path,
            0.0,
            1.0,
            None,
            None,
            &|progress| {
                if progress.progress > 0.0 {
                    chain.mark_unhealthy();
                }
            },
            &cancelled,
        );

        assert!(matches!(
            result,
            Err(EngineServiceError::OfflinePluginProcessingFailed(failed)) if failed == instance
        ));
        assert!(!output_path.exists(), "partial output must be removed");
    }

    fn offline_alignment_fixture(enabled: bool) -> (Project, PlaybackMedia, InstanceId) {
        let media_id = float_core::MediaId::from_uuid(uuid::Uuid::new_v4());
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let mut effect = serde_json::to_value(float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Gain",
            0,
        ))
        .unwrap();
        effect["enabled"] = enabled.into();
        let effect: float_core::EffectInstance = serde_json::from_value(effect).unwrap();
        assert_eq!(effect.enabled(), enabled);
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Audio,
            "Warmup alignment",
            vec![
                float_core::Clip::new(
                    float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
                    float_core::ClipPlacement::Absolute {
                        start: float_core::SampleTime::new(0).unwrap(),
                    },
                    float_core::ClipExtent::samples(128).unwrap(),
                    float_core::ClipContent::Audio(
                        float_core::AudioClipContent::new(
                            media_id,
                            float_core::SampleTime::new(0).unwrap(),
                            128,
                            float_core::StretchMode::None,
                        )
                        .unwrap(),
                    ),
                    float_core::ClipFades::default(),
                    float_core::Db::UNITY,
                )
                .unwrap(),
            ],
            vec![effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let empty = empty_project();
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        let project = Project::new(
            empty.meta().clone(),
            vec![
                track,
                float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
            ],
            float_core::MixerState::new(Some(master)),
            vec![float_core::MediaAsset::new(
                media_id,
                None,
                "media/alignment.wav",
                "alignment-fixture",
                float_core::MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        let source: Vec<f32> = (0..128).map(|frame| (frame as f32 + 1.0) / 128.0).collect();
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new(
                Arc::<[f32]>::from(source),
                1,
                project.meta().sample_rate(),
            )
            .unwrap(),
        )]);
        (project, media, instance)
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires Vital AU with its initial preset and FLOAT_PLUGIN_HOST"]
    fn vital_au_reuses_the_same_attack_after_a_held_note_without_tail() {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let mut effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Au,
                id: "aumu:Vita:Tyte".into(),
            },
            "Vital",
            0,
        );
        // Vital AU: Oscillator 1 Phase Randomization. The default varies even
        // between two fresh instances, so it cannot test processor reuse.
        effect.set_param("50802".into(), 0.0);
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        let project = Project::new(
            empty_project().meta().clone(),
            vec![
                held_note_track(effect),
                float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
            ],
            float_core::MixerState::new(Some(master)),
            Vec::new(),
        )
        .unwrap();
        let compiler = GraphCompiler::new().with_semantic_music_making_profile();
        let cache = Mutex::new(None);
        let media = PlaybackMedia::new();
        let render = || {
            // One quarter note at 120 BPM, 48 kHz; cut at its end, no tail.
            let audio =
                render_project_snapshot(&cache, &compiler, &project, &media, 1, 0, 24_000, None)
                    .unwrap();
            let editor = cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .graph
                .native_plugin_editor(instance)
                .unwrap();
            assert!(editor.chain.has_child_process());
            (audio.samples, editor)
        };
        let (first, original) = render();
        let (second, retained) = render();
        assert!(original.same_processor(&retained));
        assert!(first.iter().any(|s| s.abs() > 0.01));
        assert_eq!(first.len(), second.len());
        // Independent of onset thresholds: compare every stereo sample within
        // one 24-bit PCM step, including the first block of the attack.
        const PCM_STEP: f32 = 1.0 / 8_388_608.0;
        for (index, (a, b)) in first.iter().zip(&second).enumerate() {
            assert!((a - b).abs() <= PCM_STEP, "sample {index}: {a} vs {b}");
        }
    }

    #[cfg(target_os = "macos")]
    fn cancel_au_export_then_preview(component: &str) {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Au,
                id: component.into(),
            },
            "Cancel recovery fixture",
            0,
        );
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        let project = Project::new(
            empty_project().meta().clone(),
            vec![
                held_note_track(effect),
                float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
            ],
            float_core::MixerState::new(Some(master)),
            Vec::new(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("cancelled.wav");
        let mut service = EngineService::new_with_compiler(
            CommandBus::new(project),
            PlaybackMedia::new(),
            16,
            GraphCompiler::new().with_semantic_music_making_profile(),
            false,
        )
        .unwrap();
        service.set_export_manifest_dir(dir.path().join("manifests"));
        let (progress_tx, progress_rx) = mpsc::channel();
        let (cancelled_tx, cancelled_rx) = mpsc::sync_channel(0);
        // Enter after live state capture with the fixture's committed state.
        service
            .export_audio_from_captured_snapshot(
                ExportConfig {
                    output_path: output.clone(),
                    target_hz: 48_000,
                    bits_per_sample: 24,
                    range_kind: "project".into(),
                    is_stem: false,
                    tail_seconds: 0.0,
                },
                None,
                Box::new(move |p| {
                    let during_render = !p.done && p.progress > 0.0;
                    let _ = progress_tx.send(p);
                    if during_render {
                        cancelled_rx.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                }),
            )
            .unwrap();
        loop {
            let progress = progress_rx.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(
                !progress.done,
                "export stopped before first rendered block: {:?}",
                progress.error
            );
            if progress.progress > 0.0 {
                break;
            }
        }
        let started = Instant::now();
        assert!(service.cancel_export());
        cancelled_tx.send(()).unwrap();
        let terminal = progress_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(terminal.done);
        assert_eq!(terminal.error.as_deref(), Some("audio export cancelled"));
        assert!(!output.exists());
        let cached = || {
            service
                .offline_graph
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .graph
                .native_plugin_editor(instance)
                .unwrap()
                .chain
        };
        let before = cached();
        assert!(before.has_child_process());
        eprintln!(
            "{component}: export cancelled after first render progress in {:?}",
            started.elapsed()
        );
        let preview = service
            .render_current(0, 24_000)
            .expect("preview after cancelling export");
        assert!(
            Arc::ptr_eq(&before, &cached()),
            "preview must reuse the same child"
        );
        let peak = preview
            .samples
            .iter()
            .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
        assert_eq!(preview.samples.len(), 48_000);
        assert!(peak > 1.0e-5);
        eprintln!(
            "{component}: preview frames={} peak={peak}",
            preview.samples.len() / 2
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn apple_au_preview_succeeds_after_cancelling_export() {
        if std::env::var_os("FLOAT_PLUGIN_HOST").is_none() {
            return;
        }
        cancel_au_export_then_preview("aumu:dls :appl");
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires installed Vital AU and FLOAT_PLUGIN_HOST"]
    fn vital_au_preview_succeeds_after_cancelling_export() {
        cancel_au_export_then_preview("aumu:Vita:Tyte");
    }

    #[test]
    fn export_cancels_receipt_wait_on_a_preview_processor() {
        use float_plugin_sandbox::{SandboxBusBuffer, SandboxGainChain, SandboxQuiescenceTestGate};
        let Some(host) = std::env::var_os("FLOAT_PLUGIN_HOST") else {
            return;
        };
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_max_block_frames(128);
        let (project, _, _) = local_offline_processor(compiler.clone(), true, false);
        let gate = SandboxQuiescenceTestGate::new().unwrap();
        gate.release(); // Do not gate the preview or export warmup.
        let chain = Arc::new(
            SandboxGainChain::spawn_quiescence_test_tenant_with_gate(host, &gate).unwrap(),
        );
        let media = PlaybackMedia::new();
        let mut pool = crate::graph::BuiltinProcessorPool::default();
        pool.insert_sandbox_for_test(
            &project.tracks()[0].chain()[0],
            project.meta().sample_rate(),
            Arc::clone(&chain),
        );
        let graph = compiler
            .clone()
            .with_offline_rendering()
            .compile_reusing(&project, &media, 1, &pool)
            .unwrap();
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: playback_media_signature(&media),
            max_block_frames: compiler.max_block_frames(),
            graph,
            prepared: Vec::new(),
        }));
        render_project_snapshot(&cache, &compiler, &project, &media, 1, 0, 512, None).unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let mut export_compiler = compiler;
        export_compiler.set_offline_cancellation(Arc::clone(&cancelled));
        let result = with_offline_graph_cancellable(
            &cache,
            &export_compiler,
            &project,
            &media,
            (1, 0..i64::MAX),
            OfflineGraphRenderContext {
                export: true,
                cancelled: &cancelled,
                master_sum_target: None,
            },
            |graph| {
                assert!(Arc::ptr_eq(&graph.offline_processors(None)[0].1, &chain));
                let input = [SandboxBusBuffer::new(0, 2, 128)];
                let output = [SandboxBusBuffer::new(0, 2, 128)];
                chain.rebase_offline_render_after_warmup().unwrap();
                gate.rearm_for_test();
                chain
                    .process_bus_buffers_offline_block_checked(128, &input, &output)
                    .unwrap();
                let published = chain.input_submission_sequence_for_test();
                let deadline = Instant::now() + Duration::from_secs(5);
                while !gate.entered() && Instant::now() < deadline {
                    thread::yield_now();
                }
                assert!(
                    gate.entered(),
                    "child did not reach the gate before publishing its receipt"
                );
                cancelled.store(true, Ordering::Release);
                let got = chain.process_bus_buffers_offline_block_checked(128, &input, &output);
                gate.release();
                assert!(got.is_err(), "export did not cancel its receipt wait");
                // A timeout also returns Err without submitting; require the actual cancellation.
                assert!(
                    chain.take_offline_receipt_wait_cancelled_for_test(),
                    "pending receipt wait did not observe export cancellation"
                );
                assert_eq!(chain.input_submission_sequence_for_test(), published);
                Err::<(), _>(EngineServiceError::OfflinePluginProcessingFailed(
                    project.tracks()[0].chain()[0].id(),
                ))
            },
        );
        assert!(
            matches!(result, Err(EngineServiceError::ExportCancelled)),
            "{result:?}"
        );
    }

    #[test]
    fn offline_program_replaces_only_children_without_an_initial_overwrite() {
        use float_core::{BeatTick, MidiEvent, MidiEventKind};
        let early = float_core::TICKS_PER_QUARTER / 512;
        let pc = |tick| {
            MidiEvent::new(
                BeatTick::new(tick).unwrap(),
                MidiEventKind::ProgramChange { program: 16 },
            )
        };
        let bank = |controller| {
            MidiEvent::new(
                BeatTick::new(early).unwrap(),
                MidiEventKind::ControlChange {
                    controller,
                    value: 5,
                },
            )
        };
        let mut other = pc(0);
        other.channel = 15;
        // One graph with independent children: a short pass reaches the early event but not the late one.
        let cases = [
            (vec![], false),
            (vec![pc(early)], true),
            (vec![pc(float_core::TICKS_PER_QUARTER / 2)], false),
            (vec![pc(0), pc(early)], false),
            (vec![other, pc(early)], true),
            (vec![bank(0), bank(32), pc(early)], true),
            (vec![bank(0)], false),
            (vec![bank(32)], false),
        ];
        let compiler = GraphCompiler::new().with_max_block_frames(128);
        let mut pool = crate::graph::BuiltinProcessorPool::default();
        let mut originals = Vec::new();
        let mut edits = Vec::new();
        let mut tracks = Vec::new();
        for (events, _) in &cases {
            let (single, _, id) = delayed_foreign_graph();
            let track = single.tracks()[0].clone();
            if !events.is_empty() {
                edits.push(Command::AddMidiEvents(float_core::AddMidiEvents {
                    clip: track.clips()[0].id,
                    events: events.clone(),
                }));
            }
            // Give each deterministic gain tenant a MIDI input before replacement.
            let (_, _, chain) = local_offline_processor(compiler.clone(), true, true);
            pool.insert_sandbox_for_test(
                &track.chain()[0],
                single.meta().sample_rate(),
                chain.clone(),
            );
            originals.push((id, chain));
            tracks.push(track);
        }
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        tracks.push(float_core::Track::new(
            master,
            float_core::TrackKind::Master,
            "Master",
        ));
        let clean = Project::new(
            empty_project().meta().clone(),
            tracks,
            float_core::MixerState::new(Some(master)),
            vec![],
        )
        .unwrap();
        let mut bus = CommandBus::new(clean.clone());
        bus.apply_batch(
            Batch::new("events", edits),
            service_user_context(
                0,
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap();
        let project = bus.project();
        let media = PlaybackMedia::new();
        let graph = compiler
            .clone()
            .with_offline_rendering()
            .compile_reusing(project, &media, 1, &pool)
            .unwrap();
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: vec![],
            max_block_frames: 128,
            graph,
            prepared: vec![],
        }));
        let render = |p: &Project, abort: bool, end: i64| {
            with_offline_graph_cancellable(
                &cache,
                &compiler,
                p,
                &media,
                (1, 0..end),
                OfflineGraphRenderContext {
                    export: true,
                    cancelled: &AtomicBool::new(false),
                    master_sum_target: None,
                },
                |graph| {
                    graph.set_offline_source_end(end);
                    graph
                        .render_offline_block_checked(0, &mut [0.; 256])
                        .unwrap();
                    if abort {
                        return Err(EngineServiceError::ExportCancelled);
                    }
                    Ok(originals
                        .iter()
                        .map(|(id, _)| graph.native_plugin_editor(*id).unwrap().chain)
                        .collect::<Vec<_>>())
                },
            )
        };
        assert!(matches!(
            render(project, true, 128),
            Err(EngineServiceError::ExportCancelled)
        ));
        let second = render(project, false, 128).unwrap();
        let mut replacements = 0;
        for (((_, old), next), (events, expected)) in originals.iter().zip(&second).zip(&cases) {
            let replaced = !Arc::ptr_eq(old, next);
            replacements += usize::from(replaced);
            assert_eq!(replaced, *expected, "{events:?}");
        }
        assert_eq!(replacements, 3);
        // Shortening the export removes both bank resets from the chase.
        let third = render(project, false, 1).unwrap();
        let changed: Vec<_> = second
            .iter()
            .zip(&third)
            .enumerate()
            .filter_map(|(i, (a, b))| (!Arc::ptr_eq(a, b)).then_some(i))
            .collect();
        assert_eq!(changed, [6, 7]);
        // Deleting the clip events removes the initial PC as well.
        let fourth = render(&clean, false, 128).unwrap();
        assert!(!Arc::ptr_eq(&third[3], &fourth[3]));
    }

    #[test]
    fn repeated_offline_render_starts_with_a_fresh_fifo_on_the_same_processor() {
        let (project, media, instance) = offline_alignment_fixture(true);
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_max_block_frames(256);
        let cache = Mutex::new(None);
        // End halfway through the delayed 128-frame ramp. The old FIFO still
        // contains its second half, and the last submission was only 64 frames.
        let render = || {
            let audio =
                render_project_snapshot(&cache, &compiler, &project, &media, 1, 0, 320, None)
                    .unwrap();
            let editor = cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .graph
                .native_plugin_editor(instance)
                .unwrap();
            (audio.samples, editor)
        };
        let (first, original) = render();
        let (second, retained) = render();
        assert!(original.same_processor(&retained));
        // Check the old tail and the new onset independently: clearing only
        // the FIFO samples would still move the new ramp from frame 256 to 192.
        let onset = |samples: &[f32]| {
            samples
                .chunks_exact(2)
                .enumerate()
                .skip(128)
                .find(|(_, frame)| frame[0] != 0.0)
                .map(|(index, _)| index)
        };
        assert_eq!(onset(&first), Some(256));
        assert_eq!(onset(&second), onset(&first));
        assert!(second[..128 * 2].iter().all(|&sample| sample == 0.0));
        assert_eq!(first, second);
    }

    #[test]
    fn offline_warmup_rebase_matches_render_with_large_sandbox_capacity() {
        let compiler = GraphCompiler::new().with_max_block_frames(1024);
        let (project, media, _) = offline_alignment_fixture(true);
        let expected_graph = compiler.compile(&project, &media, 1).unwrap();
        let mut expected = vec![0.0; 8192 * 2];
        // The service renders 128-frame blocks even when the graph capacity is
        // larger. A missing child also leaves the deterministic fallback at
        // 128 frames, so a capacity-sized reference call would exceed its bus
        // buffers and return silence rather than test warmup alignment.
        for (block, output) in expected
            .chunks_mut(OFFLINE_RENDER_BLOCK_FRAMES * 2)
            .enumerate()
        {
            expected_graph
                .render_offline_block_checked((block * OFFLINE_RENDER_BLOCK_FRAMES) as u64, output)
                .unwrap();
        }

        let graph = compiler.compile(&project, &media, 1).unwrap();
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: playback_media_signature(&media),
            max_block_frames: compiler.max_block_frames(),
            graph,
            prepared: Vec::new(),
        }));

        let render =
            render_project_snapshot(&cache, &compiler, &project, &media, 2, 0, 8192, None).unwrap();
        assert_eq!(render.samples.len(), expected.len());
        assert!(expected.iter().any(|sample| *sample != 0.0));
        assert_eq!(expected, render.samples);
    }

    #[test]
    fn first_offline_render_waits_for_wall_clock_loader_and_warns() {
        let (project, graph, instance) = delayed_foreign_graph();
        let chain = graph.native_plugin_editor(instance).unwrap().chain;
        let mut cold = [0.0; 4096];
        graph.render_offline_block(0, &mut cold);
        assert!(cold.iter().all(|sample| *sample == 0.0));
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: Vec::new(),
            max_block_frames: GraphCompiler::new().max_block_frames(),
            graph,
            prepared: Vec::new(),
        }));
        // A helper-or-local control producer models loader readiness independently
        // of process() count, making samples available after wall time.
        let loader = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                if chain.push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                    sample_offset: 0,
                    parameter_id: 0,
                    value: 1.0,
                }) {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "loader gain event was not accepted within one second"
                );
                thread::sleep(Duration::from_millis(1));
            }
        });
        let started = Instant::now();
        let render = render_project_snapshot(
            &cache,
            &GraphCompiler::new(),
            &project,
            &PlaybackMedia::new(),
            2,
            0,
            8192,
            None,
        )
        .unwrap();
        loader.join().unwrap();
        assert!(started.elapsed() >= OFFLINE_WARMUP);
        assert!(render.samples.iter().any(|sample| sample.abs() > 0.01));
        assert!(
            render
                .warnings
                .iter()
                .any(|warning| warning.instance_id == instance
                    && warning.code == "plugin_load_readiness_unverified")
        );
        let retained = cache
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .graph
            .native_plugin_editor(instance)
            .unwrap();
        let second = render_project_snapshot(
            &cache,
            &GraphCompiler::new(),
            &project,
            &PlaybackMedia::new(),
            3,
            0,
            8192,
            None,
        )
        .unwrap();
        assert_eq!(second.samples, render.samples);
        assert!(
            retained.same_processor(
                &cache
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .graph
                    .native_plugin_editor(instance)
                    .unwrap()
            )
        );
    }

    fn render_alignment_audio(graph: &mut CompiledGraph) -> Result<(), EngineServiceError> {
        let mut audio = [0.0; 8192 * 2];
        for (i, block) in audio
            .chunks_exact_mut(OFFLINE_RENDER_BLOCK_FRAMES * 2)
            .enumerate()
        {
            graph.render_offline_block_checked((i * OFFLINE_RENDER_BLOCK_FRAMES) as u64, block)?;
        }
        assert!(audio.iter().any(|sample| sample.abs() > 0.01));
        Ok(())
    }

    struct LatencyFixture {
        compiler: GraphCompiler,
        project: Project,
        media: PlaybackMedia,
        cache: Mutex<Option<OfflineGraphCache>>,
        instance: InstanceId,
        chain: Arc<float_plugin_sandbox::SandboxGainChain>,
    }

    impl LatencyFixture {
        fn new(compiler: GraphCompiler) -> Self {
            Self::with_effect(compiler, true)
        }

        fn with_effect(compiler: GraphCompiler, enabled: bool) -> Self {
            let (project, media, instance) = offline_alignment_fixture(enabled);
            let graph = compiler.compile(&project, &media, 1).unwrap();
            let chain = graph.native_plugin_editor(instance).unwrap().chain;
            assert!(
                chain.has_child_process(),
                "set FLOAT_PLUGIN_HOST to the built test host"
            );
            let cache = Mutex::new(Some(OfflineGraphCache {
                project: project.clone(),
                media_signature: playback_media_signature(&media),
                max_block_frames: compiler.max_block_frames(),
                graph,
                prepared: vec![Arc::clone(&chain)],
            }));
            Self {
                compiler,
                project,
                media,
                cache,
                instance,
                chain,
            }
        }

        fn render(
            &self,
            render: impl FnOnce(&mut CompiledGraph) -> Result<(), EngineServiceError>,
        ) -> Result<(), EngineServiceError> {
            with_offline_graph(
                &self.cache,
                &self.compiler,
                &self.project,
                &self.media,
                2,
                |graph| {
                    assert!(Arc::ptr_eq(
                        &self.chain,
                        &graph.native_plugin_editor(self.instance).unwrap().chain
                    ));
                    render(graph)
                },
            )
        }
    }

    #[test]
    fn offline_render_follows_a_latency_reported_after_the_graph_was_built() {
        for compiler in [
            GraphCompiler::new(),
            GraphCompiler::new().with_semantic_music_making_profile(),
        ] {
            let fixture = LatencyFixture::new(compiler);
            let changed = Arc::clone(&fixture.chain);
            let vendor = thread::spawn(move || {
                // Synchronize with the first warmup submission, not test startup.
                let deadline = Instant::now() + OFFLINE_WARMUP;
                while changed.input_submission_sequence_for_test() == 0 {
                    assert!(Instant::now() < deadline, "child did not receive warmup");
                    thread::sleep(Duration::from_millis(1));
                }
                changed.add_child_delay_for_test(534);
            });
            let result = fixture.render(render_alignment_audio);
            vendor.join().unwrap();
            result.unwrap();
        }
    }

    #[test]
    fn offline_latency_change_is_reported_even_if_it_reverts_before_finish() {
        let f = LatencyFixture::new(GraphCompiler::new().with_semantic_music_making_profile());
        let result = f.render(|graph| {
            let mut block = [0.0; 256];
            graph.render_offline_block_checked(0, &mut block)?;
            f.chain.add_child_delay_for_test(534);
            let isolated = graph.render_offline_block_checked(128, &mut block);
            f.chain.add_child_delay_for_test(0u32.wrapping_sub(534));
            isolated?;
            graph.render_offline_block_checked(256, &mut block)?;
            Ok(())
        });
        assert!(
            matches!(result, Err(EngineServiceError::OfflinePluginLatencyChanged(id)) if id == f.instance)
        );
    }

    #[test]
    fn offline_latency_change_fails_on_both_attempts_with_the_same_child() {
        let f = LatencyFixture::new(GraphCompiler::new().with_semantic_music_making_profile());
        let initial = f.chain.dynamic_latency_samples();
        for attempt in 1..=2 {
            let result = f.render(|graph| {
                // The lane starts at A even if the preceding attempt left the child at B.
                f.chain.add_child_delay_for_test(
                    initial.wrapping_sub(f.chain.dynamic_latency_samples()),
                );
                let mut block = [0.0; 256];
                graph.render_offline_block_checked(0, &mut block)?;
                f.chain.add_child_delay_for_test(534);
                graph.render_offline_block_checked(128, &mut block)?;
                Ok(())
            });
            assert!(
                matches!(result, Err(EngineServiceError::OfflinePluginLatencyChanged(id)) if id == f.instance),
                "attempt {attempt}: {result:?}"
            );
        }
    }

    #[test]
    fn offline_latency_change_after_the_last_block_does_not_discard_valid_audio() {
        let f = LatencyFixture::new(GraphCompiler::new().with_semantic_music_making_profile());
        f.render(|graph| {
            render_alignment_audio(graph)?;
            f.chain.add_child_delay_for_test(534);
            Ok(())
        })
        .unwrap();
    }

    #[test]
    fn offline_latency_change_of_a_bypassed_plugin_keeps_the_dry_audio() {
        let f = LatencyFixture::with_effect(
            GraphCompiler::new().with_semantic_music_making_profile(),
            false,
        );
        f.render(|graph| {
            f.chain.add_child_delay_for_test(534);
            render_alignment_audio(graph)
        })
        .unwrap();
    }

    #[test]
    fn cached_processor_is_reprepared_after_reset_restarts_loading() {
        let (project, graph, instance) = delayed_foreign_graph();
        let chain = graph.native_plugin_editor(instance).unwrap().chain;
        // Model a previously settled child retained in the offline graph cache.
        assert!(
            chain.push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 0,
                value: 1.0,
            })
        );
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: Vec::new(),
            max_block_frames: GraphCompiler::new().max_block_frames(),
            graph,
            prepared: vec![Arc::clone(&chain)],
        }));

        // Component deactivation can invalidate loaded resources even though
        // the cached child Arc remains identical. Model that reset-triggered
        // reload by making the instrument silent until a delayed loader signal.
        assert!(
            chain.push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                sample_offset: 0,
                parameter_id: 0,
                value: 0.0,
            })
        );
        let loader = thread::spawn(move || {
            thread::sleep(OFFLINE_WARMUP / 2);
            assert!(
                chain.push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                    sample_offset: 0,
                    parameter_id: 0,
                    value: 1.0,
                })
            );
        });

        let started = Instant::now();
        let render = render_project_snapshot(
            &cache,
            &GraphCompiler::new(),
            &project,
            &PlaybackMedia::new(),
            2,
            0,
            8192,
            None,
        )
        .unwrap();
        loader.join().unwrap();

        assert!(started.elapsed() >= OFFLINE_WARMUP);
        assert!(render.samples.iter().any(|sample| sample.abs() > 0.01));
        assert!(render.warnings.iter().any(|warning| {
            warning.instance_id == instance && warning.code == "plugin_load_readiness_unverified"
        }));
    }

    fn local_offline_processor(
        compiler: GraphCompiler,
        enabled: bool,
        accepts_midi: bool,
    ) -> (
        Project,
        CompiledGraph,
        Arc<float_plugin_sandbox::SandboxGainChain>,
    ) {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let mut effect = serde_json::to_value(float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                // The fixture injects a local processor directly into the pool.
                // A native ID would correctly require a real child in Music.
                backend: PluginBackendKind::BuiltIn,
                id: "test.offline.local-gain".into(),
            },
            "Offline test processor",
            0,
        ))
        .unwrap();
        effect["enabled"] = enabled.into();
        let effect = serde_json::from_value(effect).unwrap();
        let track = if accepts_midi {
            held_note_track(effect)
        } else {
            float_core::Track::from_parts(
                TrackId::from_uuid(uuid::Uuid::new_v4()),
                float_core::TrackKind::Audio,
                "Audio-only effect",
                Vec::new(),
                vec![effect],
                Vec::new(),
                float_core::TrackMixState::default(),
            )
        };
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        let project = Project::new(
            empty_project().meta().clone(),
            vec![
                track,
                float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
            ],
            float_core::MixerState::new(Some(master)),
            Vec::new(),
        )
        .unwrap();
        let local = float_plugin_sandbox::SandboxGainChain::local_fallback(0);
        let inputs = local.input_bus_descriptors().to_vec();
        let outputs = local.output_bus_descriptors().to_vec();
        let chain = Arc::new(local.with_reported_layout_for_test(
            inputs,
            outputs,
            accepts_midi,
            accepts_midi,
            Vec::new(),
        ));
        let mut pool = crate::graph::BuiltinProcessorPool::default();
        pool.insert_sandbox_for_test(
            &project.tracks()[0].chain()[0],
            project.meta().sample_rate(),
            Arc::clone(&chain),
        );
        let music = compiler.is_music_making_profile();
        let graph = compiler
            .with_max_block_frames(128)
            .with_offline_rendering()
            .compile_reusing(&project, &PlaybackMedia::new(), 1, &pool)
            .unwrap();
        assert_eq!(graph.is_music_parallel_profile(), music);
        assert!(Arc::ptr_eq(
            &graph.native_plugin_editor(instance).unwrap().chain,
            &chain
        ));
        (project, graph, chain)
    }

    mod native_lane_release;

    #[test]
    fn offline_reset_cancellation_is_reported_without_a_child() {
        for from_export in [false, true] {
            for cancel in [false, true] {
                check_offline_reset_retirement_without_a_child(from_export, cancel);
            }
        }
    }

    fn check_offline_reset_retirement_without_a_child(from_export: bool, cancel: bool) {
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_offline_rendering()
            .with_max_block_frames(128);
        let (project, _, _) = local_offline_processor(compiler.clone(), true, false);
        let media = PlaybackMedia::new();
        let chain = Arc::new(
            float_plugin_sandbox::SandboxGainChain::local_fallback(0)
                .with_unresponsive_reset_for_test(),
        );
        let mut pool = crate::graph::BuiltinProcessorPool::default();
        pool.insert_sandbox_for_test(
            &project.tracks()[0].chain()[0],
            project.meta().sample_rate(),
            Arc::clone(&chain),
        );
        let instance = project.tracks()[0].chain()[0].id();
        let flag = Arc::new(AtomicBool::new(false));
        let mut export = compiler.clone();
        export.set_offline_cancellation(Arc::clone(&flag));
        let origin = if from_export { &export } else { &compiler };
        let graph = origin.compile_reusing(&project, &media, 1, &pool).unwrap();
        drop(pool);
        assert!(graph.is_music_parallel_profile());
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: playback_media_signature(&media),
            max_block_frames: compiler.max_block_frames(),
            graph,
            prepared: vec![Arc::clone(&chain)],
        }));
        if cancel {
            chain.cancel_when_reset_submitted_for_test();
        }
        let result = render_project_snapshot_with_preroll(
            &cache,
            &export,
            &project,
            &media,
            1,
            (0, 0, 128),
            OfflineGraphRenderContext {
                export: true,
                cancelled: &flag,
                master_sum_target: None,
            },
        );
        if cancel {
            assert!(
                matches!(result, Err(EngineServiceError::ExportCancelled)),
                "{result:?}"
            );
            assert!(cache.lock().unwrap().as_ref().unwrap().prepared.is_empty());
        } else {
            assert!(
                matches!(
                    result,
                    Err(EngineServiceError::Graph(
                        GraphCompileError::PluginStateCapture { .. }
                    ))
                ),
                "{result:?}"
            );
        }
        assert_eq!(chain.retired_after_offline_cancel(), cancel);
        let mut edited = project.clone();
        edited.tracks_mut()[0].set_solo(true);
        for next in [&project, &edited] {
            let preview = render_project_snapshot(&cache, &compiler, next, &media, 1, 0, 128, None);
            let adopted = cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .graph
                .native_plugin_editor(instance)
                .is_some_and(|editor| Arc::ptr_eq(&editor.chain, &chain));
            assert_eq!(
                adopted, !cancel,
                "from_export={from_export}, cancel={cancel}"
            );
            assert_eq!(preview.is_ok(), cancel, "{preview:?}");
        }
        // The fixture has no real replacement. The real-child regression
        // separately verifies that the recovered processor produces audio.
    }

    #[test]
    fn offline_replan_keeps_builtins_with_rejected_parameters() {
        let builtin = |plugin: &str, enabled| {
            let mut effect = float_core::EffectInstance::new(
                InstanceId::from_uuid(uuid::Uuid::new_v4()),
                float_core::PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: plugin.into(),
                },
                plugin,
                0,
            );
            effect.set_param("no_longer_in_catalog".into(), 1.0);
            let mut serialized = serde_json::to_value(effect).unwrap();
            serialized["enabled"] = serde_json::Value::Bool(enabled);
            serde_json::from_value::<float_core::EffectInstance>(serialized).unwrap()
        };
        let (synth, eq, bypassed_eq) = (
            builtin("float.synth", true),
            builtin("float.eq", true),
            builtin("float.eq", false),
        );
        let instances = [synth.id(), eq.id(), bypassed_eq.id()];
        let source = held_note_track(synth);
        let silent = float_core::Track::new(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Audio,
            "Other member",
        );
        let group = TrackId::from_uuid(uuid::Uuid::new_v4());
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        let group_spec = float_core::TrackOutputGroup {
            bus: group,
            members: vec![source.id(), silent.id()],
            collapsed: false,
        };
        let project = Project::new(
            empty_project().meta().clone(),
            vec![
                source,
                silent,
                float_core::Track::from_parts(
                    group,
                    float_core::TrackKind::Bus,
                    "Group",
                    Vec::new(),
                    vec![eq, bypassed_eq],
                    Vec::new(),
                    float_core::TrackMixState::default(),
                ),
                float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
            ],
            float_core::MixerState::new(Some(master)),
            Vec::new(),
        )
        .unwrap()
        .with_track_groups(vec![group_spec])
        .unwrap();
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_offline_rendering()
            .with_max_block_frames(128);
        let media = PlaybackMedia::new();
        let graph = compiler.compile(&project, &media, 1).unwrap();
        let assert_stages = |graph: &CompiledGraph| {
            for id in instances {
                assert!(
                    graph.builtin_processor_identity_for_test(id).is_some(),
                    "missing stage {id:?}"
                );
                assert!(
                    graph
                        .warnings()
                        .iter()
                        .any(|w| w.instance_id == id && w.code == "plugin_parameter_invalid")
                );
            }
            assert!(graph.processor_output_discarded(instances[2]));
        };
        assert_stages(&graph);
        let pcm = |graph: &CompiledGraph| {
            graph.reset_for_offline_render(None).unwrap();
            let mut out = vec![0.0; 32 * 256];
            for (block, samples) in out.chunks_exact_mut(256).enumerate() {
                graph
                    .render_offline_block_checked((block * 128) as u64, samples)
                    .unwrap();
            }
            out
        };
        let expected = pcm(&graph);
        assert!(expected.iter().any(|sample| sample.abs() > 0.1));
        // Call the same compiler/pool sequence used after a latency change,
        // without making a sandbox report changed latency or spawning a host.
        let pool = graph
            .builtin_processor_pool(&project)
            .with_offline_start_failures(&graph);
        let replanned = compiler
            .compile_reusing(&project, &media, 1, &pool)
            .unwrap();
        assert_stages(&replanned);
        assert_eq!(expected, pcm(&replanned));
    }

    fn offline_test_au_project(id: &str) -> (Project, InstanceId) {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Au,
                id: id.into(),
            },
            "AU",
            0,
        );
        let master = TrackId::from_uuid(uuid::Uuid::new_v4());
        let project = Project::new(
            empty_project().meta().clone(),
            vec![
                float_core::Track::from_parts(
                    TrackId::from_uuid(uuid::Uuid::new_v4()),
                    float_core::TrackKind::Audio,
                    "AU",
                    Vec::new(),
                    vec![effect],
                    Vec::new(),
                    float_core::TrackMixState::default(),
                ),
                float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
            ],
            float_core::MixerState::new(Some(master)),
            Vec::new(),
        )
        .unwrap();
        (project, instance)
    }

    #[test]
    fn offline_au_mode_note_survives_repeat_and_edit_but_stays_out_of_preview() {
        let compiler = GraphCompiler::new().with_max_block_frames(128);
        let (mut project, instance) = offline_test_au_project("test.offline.au");
        let invalid_param = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let mut eq = float_core::EffectInstance::new(
            invalid_param,
            float_core::PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.eq".into(),
            },
            "EQ",
            0,
        );
        eq.set_param("no_longer_in_catalog".into(), 1.0);
        project.tracks_mut().push(float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Audio,
            "EQ",
            Vec::new(),
            vec![eq],
            Vec::new(),
            float_core::TrackMixState::default(),
        ));
        let parameter_warning = format!("plugin_parameter_invalid:{}", invalid_param.as_uuid());
        let media = PlaybackMedia::new();
        let local = Arc::new(float_plugin_sandbox::SandboxGainChain::local_fallback(0));
        assert_eq!(local.offline_rendering_enabled(), None);
        let mut pool = crate::graph::BuiltinProcessorPool::default();
        pool.insert_sandbox_for_test(
            &project.tracks()[0].chain()[0],
            project.meta().sample_rate(),
            Arc::clone(&local),
        );
        let graph = compiler
            .compile_reusing(&project, &media, 1, &pool)
            .unwrap();
        assert_eq!(
            classify_export_warnings(graph.warnings())
                .warnings
                .as_slice(),
            std::slice::from_ref(&parameter_warning)
        );
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            graph,
            max_block_frames: compiler.max_block_frames(),
            media_signature: playback_media_signature(&media),
            prepared: Vec::new(),
        }));
        let mut initial = project.clone();
        initial.tracks_mut()[0].set_solo(true);
        // The initial render reuses the seeded test tenant across a cache miss.
        // The repeat is a hit; the edit rebuilds again without starting an OS child.
        let dir = tempfile::tempdir().unwrap();
        let render = |project: &Project, cancelled: &AtomicBool| {
            let output = dir.path().join(format!("{}.wav", uuid::Uuid::new_v4()));
            let config = ExportConfig {
                output_path: output.clone(),
                target_hz: project.meta().sample_rate(),
                bits_per_sample: 24,
                range_kind: "all".into(),
                is_stem: false,
                tail_seconds: 0.0,
            };
            render_export_graph(
                &cache,
                &compiler,
                project,
                &media,
                1,
                export_render_request(0, 128, 0).unwrap(),
                &config,
                &output,
                0.0,
                1.0,
                None,
                None,
                &|_| {},
                cancelled,
            )
        };
        let check = |classified: ExportRenderWarnings| {
            assert_eq!(
                classified.warnings.as_slice(),
                std::slice::from_ref(&parameter_warning)
            );
            assert_eq!(
                classified.readiness_notes,
                [
                    format!(
                        "plugin_offline_render_mode_unverified:{}",
                        instance.as_uuid()
                    ),
                    format!("plugin_load_readiness_unverified:{}", instance.as_uuid()),
                ]
            );
            let current = cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .graph
                .native_plugin_editor(instance)
                .unwrap()
                .chain;
            assert!(Arc::ptr_eq(&local, &current));
        };
        let idle = AtomicBool::new(false);
        check(render(&initial, &idle).unwrap());
        check(render(&initial, &idle).unwrap());
        check(render(&project, &idle).unwrap());
        assert!(matches!(
            render(&project, &AtomicBool::new(true)),
            Err(EngineServiceError::ExportCancelled)
        ));
        // Remove the unrelated invalid EQ. measure_mix accepts only load
        // readiness warnings, not mode diagnostics, in the analysis render.
        project.tracks_mut().pop();
        let preview =
            render_project_snapshot(&cache, &compiler, &project, &media, 1, 0, 128, None).unwrap();
        assert_eq!(
            preview.warnings,
            [crate::GraphCompileWarning {
                code: "plugin_load_readiness_unverified",
                instance_id: instance
            }]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires Apple's AULowpass and FLOAT_PLUGIN_HOST"]
    fn aulowpass_mode_fallback_is_an_export_note_only() {
        let (source, media, _) = offline_alignment_fixture(true);
        let (fixture, instance) = offline_test_au_project("aufx:lpas:appl");
        let mut tracks = fixture.tracks().to_vec();
        tracks[0] = float_core::Track::from_parts(
            tracks[0].id(),
            float_core::TrackKind::Audio,
            "Lowpass",
            source.tracks()[0].clips().to_vec(),
            tracks[0].chain().to_vec(),
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            fixture.meta().clone(),
            tracks,
            fixture.mixer().clone(),
            source.pool().to_vec(),
        )
        .unwrap();
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_max_block_frames(128);
        let cache = Mutex::new(None);
        let dir = tempfile::tempdir().unwrap();
        let export = |step: &str, cancelled: &Arc<AtomicBool>| {
            let output = dir.path().join(format!("{step}.wav"));
            let config = ExportConfig {
                output_path: output.clone(),
                target_hz: project.meta().sample_rate(),
                bits_per_sample: 24,
                range_kind: "all".into(),
                is_stem: false,
                tail_seconds: 0.0,
            };
            let mut compiler = compiler.clone();
            compiler.set_offline_cancellation(Arc::clone(cancelled));
            let result = render_export_graph(
                &cache,
                &compiler,
                &project,
                &media,
                1,
                export_render_request(0, 512, 0).unwrap(),
                &config,
                &output,
                0.0,
                1.0,
                None,
                None,
                &|_| {},
                cancelled,
            );
            if let Ok(warnings) = &result {
                let any_audio = hound::WavReader::open(output)
                    .unwrap()
                    .into_samples::<i32>()
                    .any(|value| value.unwrap() != 0);
                eprintln!(
                    "{step}: warnings={:?}; readiness={:?}; nonzero={any_audio}",
                    warnings.warnings, warnings.readiness_notes
                );
                assert!(warnings.warnings.is_empty());
                assert!(warnings.readiness_notes.contains(&format!(
                    "plugin_offline_render_unsupported:{}",
                    instance.as_uuid()
                )));
                assert!(any_audio);
            } else {
                assert!(!output.exists());
            }
            result
        };
        let preview = |step: &str| {
            let rendered =
                render_project_snapshot(&cache, &compiler, &project, &media, 1, 0, 512, None)
                    .unwrap();
            let warnings = classify_export_warnings(&rendered.warnings);
            let peak = rendered
                .samples
                .iter()
                .fold(0.0_f32, |peak, sample| peak.max(sample.abs()));
            eprintln!(
                "{step}: warnings={:?}; readiness={:?}; peak={peak}",
                warnings.warnings, warnings.readiness_notes
            );
            assert!(warnings.warnings.is_empty());
            assert_eq!(
                warnings.readiness_notes,
                [format!(
                    "plugin_load_readiness_unverified:{}",
                    instance.as_uuid()
                )]
            );
            assert!(peak > 0.0);
        };
        let chain = || {
            cache
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .graph
                .native_plugin_editor(instance)
                .unwrap()
                .chain
        };
        let idle = Arc::new(AtomicBool::new(false));
        export("01-first-export", &idle).unwrap();
        let first = chain();
        assert_eq!(first.offline_rendering_enabled(), Some(false));
        export("02-repeat-export", &idle).unwrap();
        preview("03-preview");
        export("04-export", &idle).unwrap();
        let original = chain();
        assert!(Arc::ptr_eq(&first, &original));
        original.rebase_offline_render_after_warmup().unwrap();
        let pid = original.child_pid_for_test();
        assert!(
            std::process::Command::new("/bin/kill")
                .args(["-STOP", &pid.to_string()])
                .status()
                .unwrap()
                .success()
        );
        original.cancel_when_reset_submitted_for_test();
        let cancelled = export("05-reset-cancel", &Arc::new(AtomicBool::new(false)));
        assert!(matches!(
            cancelled,
            Err(EngineServiceError::ExportCancelled)
        ));
        assert!(original.retired_after_offline_cancel());
        eprintln!("05-reset-cancel: ExportCancelled, old child {pid} retired");
        preview("06-recovered-preview");
        let replacement = chain();
        assert_ne!(replacement.child_pid_for_test(), pid);
        assert_eq!(replacement.offline_rendering_enabled(), Some(false));
        export("07-recovered-export", &idle).unwrap();
        assert!(Arc::ptr_eq(&replacement, &chain()));
    }

    #[test]
    fn offline_latency_replan_preserves_a_failed_start() {
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_offline_rendering();
        let (project, instance) = offline_test_au_project("test.offline.au");
        let chain = Arc::new(
            float_plugin_sandbox::SandboxGainChain::local_fallback(0)
                .with_unresponsive_reset_for_test(),
        );
        let media = PlaybackMedia::new();
        let failed = compiler
            .clone()
            .with_disabled_plugins(["au:test.offline.au".into()])
            .compile(&project, &media, 1)
            .unwrap();
        let mut pool = failed
            .builtin_processor_pool(&project)
            .with_offline_start_failures(&failed);
        // A successful candidate would clear the warning if the replan retried.
        pool.insert_sandbox_for_test(
            &project.tracks()[0].chain()[0],
            project.meta().sample_rate(),
            chain,
        );
        let replanned = compiler
            .compile_reusing(&project, &media, 1, &pool)
            .unwrap();
        assert!(replanned.offline_processors(None).is_empty());
        assert!(replanned.native_plugin_editor(instance).is_none());
        assert_eq!(replanned.warnings(), failed.warnings());
        assert_eq!(
            unavailable_export_plugins(&replanned, &project, None)[0].reason,
            "plugin_unavailable"
        );
    }

    #[cfg(unix)]
    #[test]
    fn offline_reset_cancellation_replaces_child_for_preview_and_export() {
        let Some(_) = std::env::var_os("FLOAT_PLUGIN_HOST") else {
            return;
        };
        for export_first in [false, true] {
            let (project, media, instance) = offline_alignment_fixture(true);
            let dir = tempfile::tempdir().unwrap();
            let mut bytes = b"FDGS".to_vec();
            bytes.extend_from_slice(&0.25_f64.to_le_bytes());
            let saved = float_persist::store_plugin_state(dir.path(), &bytes).unwrap();
            let mut commands = vec![Command::LoadPluginPreset(LoadPluginPreset {
                instance,
                preset_ref: saved.hash.clone(),
                clear_parameter_overrides: false,
            })];
            let expected_gain: f64 = if export_first {
                commands.push(Command::SetEffectParam(float_core::SetEffectParam {
                    instance,
                    param_id: "gain".into(),
                    value: 0.5,
                }));
                0.5
            } else {
                0.25
            };
            let mut bus = CommandBus::new(project);
            bus.apply_batch(
                Batch::new("offline recovery state", commands),
                service_user_context(
                    0,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                ),
            )
            .unwrap();
            let project = bus.project().clone();
            let compiler = GraphCompiler::with_project_dir(dir.path())
                .with_semantic_music_making_profile()
                .with_max_block_frames(128);
            let cache = Mutex::new(None);
            let preview = |project: &Project| {
                render_project_snapshot(&cache, &compiler, project, &media, 1, 0, 512, None)
            };
            let export = |flag: &Arc<AtomicBool>| {
                let mut compiler = compiler.clone();
                compiler.set_offline_cancellation(Arc::clone(flag));
                render_project_snapshot_with_preroll(
                    &cache,
                    &compiler,
                    &project,
                    &media,
                    1,
                    (0, 0, 512),
                    OfflineGraphRenderContext {
                        export: true,
                        cancelled: flag,
                        master_sum_target: None,
                    },
                )
            };
            let ready_chain = || {
                cache
                    .lock()
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .graph
                    .native_plugin_editor(instance)
                    .unwrap()
                    .chain
            };
            let idle = Arc::new(AtomicBool::new(false));
            let before = if export_first {
                export(&idle)
            } else {
                preview(&project)
            }
            .unwrap();
            assert!(before.samples.iter().any(|sample| *sample != 0.0));
            let original = ready_chain();
            let pid = original.child_pid_for_test().to_string();
            assert!(
                std::process::Command::new("/bin/kill")
                    .args(["-STOP", &pid])
                    .status()
                    .unwrap()
                    .success()
            );
            original.cancel_when_reset_submitted_for_test();
            let flag = Arc::new(AtomicBool::new(false));
            let started = Instant::now();
            let stopped = export(&flag);
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "cancel waited for the reset deadline"
            );
            assert!(
                matches!(stopped, Err(EngineServiceError::ExportCancelled)),
                "{stopped:?}"
            );
            let old = Arc::downgrade(&original);
            drop(original);
            let mut preview_project = project.clone();
            if export_first {
                // Exercise both recovery on a cache hit and recovery after an
                // unrelated project edit (solo on the only source track).
                preview_project.tracks_mut()[0].set_solo(true);
            }
            assert_eq!(preview(&preview_project).unwrap().samples, before.samples);
            assert!(
                old.upgrade().is_none(),
                "the obsolete child is still retained"
            );
            let replacement = ready_chain();
            assert_ne!(replacement.child_pid_for_test().to_string(), pid);
            assert_eq!(replacement.reflected_state(), Some(Some(saved.hash)));
            assert_eq!(
                replacement.save_state().unwrap()[4..],
                expected_gain.to_le_bytes()
            );
            assert_eq!(export(&idle).unwrap().samples, before.samples);
            assert!(Arc::ptr_eq(&replacement, &ready_chain()));
            if export_first {
                // A child that exits independently must still fail the next
                // render; a reset cancellation is the only new retry case.
                replacement.terminate_child_for_test();
                assert_eq!(
                    replacement.poll_health(),
                    float_plugin_sandbox::PluginHealth::Crashed
                );
                assert!(preview(&project).is_err());
                assert!(Arc::ptr_eq(&replacement, &ready_chain()));
            }
        }
    }

    #[test]
    fn offline_bypassed_instrument_skips_reset_midi_on_repeated_renders() {
        let (_, graph, chain) = local_offline_processor(GraphCompiler::new(), false, true);
        assert!(graph.offline_processors(None).is_empty());
        for _ in 0..10 {
            let before = chain.queued_midi_events_for_test();
            graph.reset_for_offline_render(None).unwrap();
            assert_eq!(chain.queued_midi_events_for_test(), before);
            graph
                .render_offline_block_checked(0, &mut [0.0; 256])
                .unwrap();
        }
        assert_eq!(chain.input_submission_sequence_for_test(), 0);
    }

    fn cancel_offline_preparation_before_first_block(graph: &CompiledGraph) {
        // Deterministically cancel between reset and the first warmup block,
        // the two production phases of reset_and_prepare_offline_processors.
        assert!(matches!(
            prepare_offline_processors(
                graph,
                &mut Vec::new(),
                4_000,
                Duration::from_millis(64),
                &AtomicBool::new(true),
                None,
                &mut Duration::from_secs(5),
            ),
            Err(EngineServiceError::ExportCancelled)
        ));
    }

    #[test]
    fn offline_export_recovers_after_ten_aborted_preparations_in_music() {
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_max_block_frames(128);
        let (project, graph, chain) = local_offline_processor(compiler.clone(), true, true);
        let mut failures = Vec::new();
        for attempt in 1..=10 {
            if graph.reset_for_offline_render(None).is_ok() {
                cancel_offline_preparation_before_first_block(&graph);
            } else {
                failures.push(attempt);
            }
            assert_eq!(chain.input_submission_sequence_for_test(), 0);
        }
        let media = PlaybackMedia::new();
        let cache = Mutex::new(Some(OfflineGraphCache {
            project: project.clone(),
            media_signature: playback_media_signature(&media),
            max_block_frames: compiler.max_block_frames(),
            graph,
            prepared: Vec::new(),
        }));
        let result = render_project_snapshot_with_preroll(
            &cache,
            &compiler,
            &project,
            &media,
            1,
            (0, 0, 256),
            OfflineGraphRenderContext {
                export: true,
                cancelled: &AtomicBool::new(false),
                master_sum_target: None,
            },
        );
        assert!(
            failures.is_empty(),
            "failed reset attempts: {failures:?}; next export render error: {:?}",
            result.as_ref().err()
        );
        assert_eq!(result.unwrap().samples.len(), 512);
        assert!(
            chain.input_submission_sequence_for_test() > 0,
            "export must use the retained processor"
        );
    }

    #[test]
    fn music_offline_retry_matches_clean_first_packet_and_audio() {
        use float_plugin_sandbox::{SandboxGainChain, SandboxMidiEvent};

        let Some(host) = std::env::var_os("FLOAT_PLUGIN_HOST") else {
            return;
        };
        let compiler = GraphCompiler::new()
            .with_semantic_music_making_profile()
            .with_max_block_frames(128);
        let (project, _, _) = local_offline_processor(compiler.clone(), true, true);
        let prepare_and_render = |aborted: bool| {
            let chain = Arc::new(
                SandboxGainChain::spawn_tenant(
                    &host,
                    "builtin-test:dev.floatdaw.sandbox-midi-probe",
                    0,
                )
                .unwrap(),
            );
            let mut pool = crate::graph::BuiltinProcessorPool::default();
            pool.insert_sandbox_for_test(
                &project.tracks()[0].chain()[0],
                project.meta().sample_rate(),
                Arc::clone(&chain),
            );
            let graph = compiler
                .clone()
                .with_offline_rendering()
                .compile_reusing(&project, &PlaybackMedia::new(), 1, &pool)
                .unwrap();
            assert!(graph.is_music_parallel_profile());
            assert!(Arc::ptr_eq(&graph.offline_processors(None)[0].1, &chain));
            if aborted {
                // The sandbox regressions cover the two ways the previous
                // receipt can abort this submission. Recreate that next slot
                // here to verify the Music warmup and subsequent audio.
                assert!(chain.push_midi_event(SandboxMidiEvent {
                    sample_offset: 40,
                    data: [0x90, 61, 100]
                }));
            }
            // Slow the simulated settling clock so the first packet stays
            // in the ring even while the live child activity counter settles.
            reset_and_prepare_offline_processors(
                &graph,
                &mut Vec::new(),
                128,
                Duration::from_millis(64),
                &AtomicBool::new(false),
                None,
                &mut Duration::from_secs(5),
            )
            .unwrap();
            let first = chain.published_midi_packet_for_test(1);
            let mut audio = [0.0; 128 * 2 * 3];
            for (index, block) in audio.chunks_exact_mut(128 * 2).enumerate() {
                graph
                    .render_offline_block_checked((128 * index) as u64, block)
                    .unwrap();
            }
            assert!(audio.iter().any(|sample| *sample > 0.0));
            (first, audio)
        };
        let (clean, clean_audio) = prepare_and_render(false);
        let (retry, retry_audio) = prepare_and_render(true);
        assert_eq!(clean.1.len(), 32);
        assert_eq!(retry, clean, "first warmup packet after interrupted render");
        assert_eq!(retry_audio, clean_audio);
    }

    #[test]
    fn offline_audio_only_processor_skips_final_warmup_blocks_in_music() {
        let (_, graph, chain) = local_offline_processor(
            GraphCompiler::new().with_semantic_music_making_profile(),
            true,
            false,
        );
        // Already settled: no ordinary warmup blocks. The child is selected
        // for preparation, but must receive neither CC120 nor its silent drain.
        let instances = reset_and_prepare_offline_processors(
            &graph,
            &mut Vec::new(),
            4_000,
            Duration::ZERO,
            &AtomicBool::new(false),
            None,
            &mut Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(instances.len(), 1);
        assert_eq!(chain.input_submission_sequence_for_test(), 0);
        assert!(chain.queued_midi_events_for_test().is_empty());
    }

    #[test]
    fn offline_release_waits_for_continuous_silence_before_cut() {
        use float_plugin_sandbox::SandboxBusBuffer;

        // At 4 kHz, 100 ms rounds up to four 128-frame packets. The release
        // returns in the second bus after a three-packet gap.
        let mut outputs = [
            SandboxBusBuffer::new(0, 1, 128),
            SandboxBusBuffer::new(1, 2, 256),
        ];
        let mut cuts = Vec::new();
        let mut packets = 0;
        outputs[1].right()[127].store(0.2_f32.to_bits(), Ordering::Relaxed);
        outputs[1].right()[128].store(0.2_f32.to_bits(), Ordering::Relaxed);
        process_warmup_blocks(
            true,
            4_000,
            128,
            &AtomicBool::new(false),
            &mut Duration::from_secs(5),
            &mut outputs,
            |cut, buses| {
                packets += 1;
                if cut {
                    cuts.push(packets);
                }
                let sample: f32 = if packets == 4 { -0.2 } else { 0.0 };
                buses[1].right()[127].store(sample.to_bits(), Ordering::Relaxed);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(cuts, [9]);
        assert_eq!(packets, 13);
    }

    #[test]
    fn offline_release_shares_time_across_noisy_processors() {
        use float_plugin_sandbox::SandboxBusBuffer;

        // Scale the shared budget down. The first packet exhausts it, so even
        // a continuously sounding next child must go directly to CC120.
        let mut remaining = Duration::from_millis(1);
        let mut cuts = Vec::new();
        for child in 0..3 {
            let mut outputs = [SandboxBusBuffer::new(0, 1, 128)];
            outputs[0].left()[0].store(0.1_f32.to_bits(), Ordering::Relaxed);
            let mut packets = 0;
            process_warmup_blocks(
                true,
                4_000,
                128,
                &AtomicBool::new(false),
                &mut remaining,
                &mut outputs,
                |cut, _| {
                    packets += 1;
                    if child == 0 && packets == 1 {
                        thread::sleep(Duration::from_millis(2));
                    }
                    if cut {
                        cuts.push(packets);
                    }
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(packets, cuts[child] + 4);
        }
        assert_eq!(cuts, [2, 1, 1]);
        assert!(remaining.is_zero());
    }

    #[test]
    fn offline_release_bounds_endless_output_and_honors_cancellation() {
        use float_plugin_sandbox::SandboxBusBuffer;

        for cancel in [false, true] {
            let mut outputs = [SandboxBusBuffer::new(0, 1, 128)];
            outputs[0].left()[0].store(0.1_f32.to_bits(), Ordering::Relaxed);
            let cancelled = AtomicBool::new(false);
            let mut packets = 0;
            let mut cut_at = None;
            let result = process_warmup_blocks(
                true,
                4_000,
                128,
                &cancelled,
                &mut Duration::from_secs(5),
                &mut outputs,
                |cut, _| {
                    packets += 1;
                    if cut {
                        cut_at = Some(packets);
                    }
                    if cancel && packets == 3 {
                        cancelled.store(true, Ordering::Release);
                    }
                    Ok(())
                },
            );
            if cancel {
                assert!(matches!(result, Err(EngineServiceError::ExportCancelled)));
                assert_eq!((packets, cut_at), (3, None));
            } else {
                result.unwrap();
                assert_eq!(cut_at, Some(1_251)); // 40 seconds at 4 kHz plus the cut
                assert_eq!(packets, 1_255);
            }
        }
    }

    #[test]
    fn offline_warmup_releases_first_and_cuts_once_before_silent_drain() {
        use float_plugin_sandbox::SandboxMidiEvent;

        let (_, graph, chain) = local_offline_processor(
            GraphCompiler::new().with_semantic_music_making_profile(),
            true,
            true,
        );
        graph.reset_for_offline_render(None).unwrap();
        cancel_offline_preparation_before_first_block(&graph);
        assert_eq!(chain.input_submission_sequence_for_test(), 0);
        // Use a simulated 4 kHz clock (32 ms per block) to keep the pass
        // in the input ring without assuming an exact number of warmup blocks.
        reset_and_prepare_offline_processors(
            &graph,
            &mut Vec::new(),
            4_000,
            Duration::from_millis(64),
            &AtomicBool::new(false),
            None,
            &mut Duration::from_secs(5),
        )
        .unwrap();
        let last = chain.input_submission_sequence_for_test();
        // 100 ms rounded up to four silent packets after the cut.
        assert!(last >= 6);
        for sequence in 1..=last {
            let controllers: &[u8] = if sequence == 1 {
                &[64, 123]
            } else if sequence == last - 4 {
                &[120]
            } else {
                &[]
            };
            let expected = (0..16)
                .flat_map(|channel| {
                    controllers.iter().map(move |&cc| SandboxMidiEvent {
                        sample_offset: 0,
                        data: [0xB0 | channel, cc, 0],
                    })
                })
                .collect::<Vec<_>>();
            let (frames, events) = chain.published_midi_packet_for_test(sequence);
            assert_eq!(frames, OFFLINE_RENDER_BLOCK_FRAMES);
            assert_eq!(events, expected, "warmup packet {sequence} of {last}");
        }
        assert!(chain.queued_midi_events_for_test().is_empty());
    }

    #[test]
    fn warmup_budget_and_cancel_do_not_claim_vendor_readiness() {
        let (_, graph, instance) = delayed_foreign_graph();
        let mut prepared = Vec::new();
        let warnings = prepare_offline_processors(
            &graph,
            &mut prepared,
            48_000,
            Duration::from_millis(20),
            &AtomicBool::new(false),
            None,
            &mut Duration::from_secs(5),
        )
        .unwrap();
        assert_eq!(warnings, vec![instance]);
        let mut output = [0.0; 4096];
        graph.render_offline_block(0, &mut output);
        assert!(
            output.iter().all(|sample| *sample == 0.0),
            "a longer loader can remain silent"
        );
        prepared.clear();
        let cancelled = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(25));
                cancelled.store(true, Ordering::Release);
            });
            assert!(matches!(
                prepare_offline_processors(
                    &graph,
                    &mut prepared,
                    48_000,
                    OFFLINE_WARMUP,
                    &cancelled,
                    None,
                    &mut Duration::from_secs(5),
                ),
                Err(EngineServiceError::ExportCancelled)
            ));
        });
        assert!(prepared.is_empty(), "cancelled preparation must be retried");
    }

    #[test]
    fn sdk_instrument_role_rejects_propose_only_before_returning_a_draft() {
        let Some(bundle) = std::env::var_os("FLOAT_VST3_SYNTH_BUNDLE") else {
            assert!(std::env::var_os("FLOAT_REQUIRE_VST3_SDK").is_none());
            return;
        };
        let track = TrackId::from_uuid(uuid::Uuid::new_v4());
        let mut service =
            EngineService::new(CommandBus::new(empty_project()), PlaybackMedia::new(), 16).unwrap();
        service
            .apply_batch(
                Batch::new(
                    "Setup",
                    vec![
                        Command::AddTrack(float_core::AddTrack {
                            id: track,
                            kind: float_core::TrackKind::Midi,
                            name: "Synth".into(),
                        }),
                        Command::InsertEffect(float_core::InsertEffect {
                            track,
                            instance: InstanceId::from_uuid(uuid::Uuid::new_v4()),
                            plugin_id: "builtin:float.synth".into(),
                            at: 0,
                        }),
                    ],
                ),
                service_user_context(
                    1,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
                ),
            )
            .unwrap();
        let before = service.project().clone();
        let revision = service.revision();
        let error = service
            .propose_batch(
                Batch::new(
                    "Native proposal",
                    vec![Command::InsertEffect(float_core::InsertEffect {
                        track,
                        instance: InstanceId::from_uuid(uuid::Uuid::new_v4()),
                        plugin_id: format!("vst3:{}", bundle.to_string_lossy()),
                        at: 1,
                    })],
                ),
                ApplyContext::propose(
                    Actor::AI {
                        session_id: "model".into(),
                    },
                    Timestamp::new(2),
                    CommandPolicy::for_level(PermissionLevel::ProposeOnly, 64),
                ),
            )
            .unwrap_err();
        assert!(
            matches!(error, EngineServiceError::Command(CommandError::MultipleInstruments(t)) if t == track)
        );
        assert_eq!(service.project(), &before);
        assert_eq!(service.revision(), revision);
    }

    fn empty_project() -> Project {
        let sample_rate = 48_000;
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(9_094)),
            sample_rate,
            float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        Project::new(
            meta,
            Vec::new(),
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap()
    }

    #[test]
    fn service_render_rejects_a_project_asset_missing_from_the_playback_pool() {
        let base = empty_project();
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x9_105));
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x9_106)),
            float_core::TrackKind::Audio,
            "Missing media fixture",
            vec![
                float_core::Clip::new(
                    float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0x9_107)),
                    float_core::ClipPlacement::Absolute {
                        start: float_core::SampleTime::ZERO,
                    },
                    float_core::ClipExtent::samples(128).unwrap(),
                    float_core::ClipContent::Audio(
                        float_core::AudioClipContent::new(
                            media_id,
                            float_core::SampleTime::ZERO,
                            128,
                            float_core::StretchMode::None,
                        )
                        .unwrap(),
                    ),
                    float_core::ClipFades::default(),
                    float_core::Db::UNITY,
                )
                .unwrap(),
            ],
            Vec::new(),
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            vec![float_core::MediaAsset::new(
                media_id,
                None,
                "media/missing.wav",
                "missing-fixture-hash",
                float_core::MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        let compiler = GraphCompiler::new();
        let media = PlaybackMedia::new();
        let cache = Mutex::new(None);
        let result = render_project_snapshot(&cache, &compiler, &project, &media, 1, 0, 128, None);
        assert!(
            result.is_err(),
            "render accepted a project whose required media was absent"
        );
    }

    #[test]
    fn export_render_applies_requested_range_and_tail_to_real_audio() {
        let base = empty_project();
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x9_108));
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x9_109)),
            float_core::TrackKind::Audio,
            "Range fixture",
            vec![
                float_core::Clip::new(
                    float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0x9_10a)),
                    float_core::ClipPlacement::Absolute {
                        start: float_core::SampleTime::ZERO,
                    },
                    float_core::ClipExtent::samples(128).unwrap(),
                    float_core::ClipContent::Audio(
                        float_core::AudioClipContent::new(
                            media_id,
                            float_core::SampleTime::ZERO,
                            128,
                            float_core::StretchMode::None,
                        )
                        .unwrap(),
                    ),
                    float_core::ClipFades::default(),
                    float_core::Db::UNITY,
                )
                .unwrap(),
            ],
            Vec::new(),
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            vec![float_core::MediaAsset::new(
                media_id,
                None,
                "media/range.wav",
                "range-fixture-hash",
                float_core::MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new(
                Arc::<[f32]>::from(
                    (0..128)
                        .map(|frame| (frame as f32 + 1.0) / 128.0)
                        .collect::<Vec<_>>(),
                ),
                1,
                project.meta().sample_rate(),
            )
            .unwrap(),
        )]);
        let compiler = GraphCompiler::new();
        let cache = Mutex::new(None);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("range.wav");
        let config = ExportConfig {
            output_path: output.clone(),
            target_hz: project.meta().sample_rate(),
            bits_per_sample: 24,
            range_kind: "loop".into(),
            is_stem: false,
            tail_seconds: 0.0,
        };
        render_export_graph(
            &cache,
            &compiler,
            &project,
            &media,
            1,
            export_render_request(16, 64, 8).unwrap(),
            &config,
            &output,
            0.0,
            1.0,
            None,
            None,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        let reader = hound::WavReader::open(&output).unwrap();
        assert_eq!(reader.duration(), 56);
        assert!(
            reader
                .into_samples::<i32>()
                .any(|sample| sample.unwrap() != 0)
        );
    }

    #[test]
    fn export_range_preserves_stateful_audio_history_from_project_start() {
        let base = empty_project();
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x9_10b));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x9_10c));
        let clip = float_core::Clip::new(
            float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0x9_10d)),
            float_core::ClipPlacement::Absolute {
                start: float_core::SampleTime::ZERO,
            },
            float_core::ClipExtent::samples(128).unwrap(),
            float_core::ClipContent::Audio(
                float_core::AudioClipContent::new(
                    media_id,
                    float_core::SampleTime::ZERO,
                    128,
                    float_core::StretchMode::None,
                )
                .unwrap(),
            ),
            float_core::ClipFades::default(),
            float_core::Db::UNITY,
        )
        .unwrap();
        let mut delay = float_core::EffectInstance::new(
            float_core::InstanceId::from_uuid(uuid::Uuid::from_u128(0x9_10e)),
            float_core::PluginId {
                backend: float_core::PluginBackendKind::BuiltIn,
                id: "float.delay".into(),
            },
            "history delay",
            0,
        );
        delay.set_param("time_ms".into(), 1.0);
        delay.set_param("feedback".into(), 0.5);
        delay.set_param("mix".into(), 1.0);
        let track = float_core::Track::from_parts(
            track_id,
            float_core::TrackKind::Audio,
            "History",
            vec![clip],
            vec![delay],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            vec![float_core::MediaAsset::new(
                media_id,
                None,
                "media/history.wav",
                "history-fixture",
                float_core::MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        let mut impulse = vec![0.0_f32; 256];
        impulse[0] = 1.0;
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new(
                Arc::<[f32]>::from(impulse),
                1,
                project.meta().sample_rate(),
            )
            .unwrap(),
        )]);
        let compiler = GraphCompiler::new();
        let cache = Mutex::new(None);
        let full =
            render_project_snapshot(&cache, &compiler, &project, &media, 1, 0, 128, None).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("history.wav");
        let config = ExportConfig {
            output_path: output.clone(),
            target_hz: 48_000,
            bits_per_sample: 24,
            range_kind: "loop".into(),
            is_stem: false,
            tail_seconds: 0.0,
        };
        render_export_graph(
            &cache,
            &compiler,
            &project,
            &media,
            2,
            export_render_request(40, 80, 7).unwrap(),
            &config,
            &output,
            0.0,
            1.0,
            None,
            None,
            &|_| {},
            &AtomicBool::new(false),
        )
        .unwrap();
        let ranged = hound::WavReader::open(&output)
            .unwrap()
            .into_samples::<i32>()
            .map(|s| s.unwrap())
            .collect::<Vec<_>>();
        let expected = &full.samples[40 * 2..87 * 2];
        assert_eq!(ranged.len(), expected.len());
        assert!(
            expected.iter().any(|sample| sample.abs() > 1e-6),
            "fixture must place delayed energy inside the selected range"
        );
        for (actual, expected) in ranged.iter().zip(expected) {
            assert!(
                (*actual as f64 / 8_388_608.0 - f64::from(*expected)).abs() < 2e-6,
                "range differs from full render slice"
            );
        }
    }

    #[test]
    fn render_current_rejects_empty_and_reversed_ranges() {
        let project = empty_project();
        let service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 64).unwrap();

        let empty = service.render_current(32, 32);
        let reversed = service.render_current(64, 32);
        assert!(empty.is_err(), "empty render ranges must be rejected");
        assert!(reversed.is_err(), "reversed render ranges must be rejected");

        service.shutdown().unwrap();
    }

    #[test]
    fn render_current_range_preserves_delay_history_from_project_start() {
        let base = empty_project();
        let media_id = MediaId::from_uuid(uuid::Uuid::from_u128(0x9_10f));
        let clip = float_core::Clip::new(
            float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0x9_110)),
            float_core::ClipPlacement::Absolute {
                start: float_core::SampleTime::ZERO,
            },
            float_core::ClipExtent::samples(256).unwrap(),
            float_core::ClipContent::Audio(
                float_core::AudioClipContent::new(
                    media_id,
                    float_core::SampleTime::ZERO,
                    256,
                    float_core::StretchMode::None,
                )
                .unwrap(),
            ),
            float_core::ClipFades::default(),
            float_core::Db::UNITY,
        )
        .unwrap();
        let mut delay = float_core::EffectInstance::new(
            float_core::InstanceId::from_uuid(uuid::Uuid::from_u128(0x9_111)),
            float_core::PluginId {
                backend: float_core::PluginBackendKind::BuiltIn,
                id: "float.delay".into(),
            },
            "history delay",
            0,
        );
        delay.set_param("time_ms".into(), 1.0);
        delay.set_param("feedback".into(), 0.5);
        delay.set_param("mix".into(), 1.0);
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x9_112)),
            float_core::TrackKind::Audio,
            "History",
            vec![clip],
            vec![delay],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            vec![float_core::MediaAsset::new(
                media_id,
                None,
                "media/history.wav",
                "history-fixture",
                float_core::MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        let mut impulse = vec![0.0_f32; 256];
        impulse[0] = 1.0;
        let media = PlaybackMedia::from([(
            media_id,
            float_media::MediaBuffer::new(
                Arc::<[f32]>::from(impulse),
                1,
                project.meta().sample_rate(),
            )
            .unwrap(),
        )]);
        let full_service =
            EngineService::new(CommandBus::new(project.clone()), media.clone(), 64).unwrap();
        let range_service = EngineService::new(CommandBus::new(project), media, 64).unwrap();

        let full = full_service.render_current(0, 256).unwrap();
        let ranged = range_service.render_current(40, 200).unwrap();
        let expected = &full.samples[40 * 2..200 * 2];
        assert_eq!(ranged.samples.len(), expected.len());
        assert!(expected.iter().any(|sample| sample.abs() > 1e-6));
        assert_eq!(ranged.samples, expected);

        full_service.shutdown().unwrap();
        range_service.shutdown().unwrap();
    }

    fn project_with_track() -> (Project, TrackId) {
        let project = empty_project();
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x9_104));
        let track = float_core::Track::from_parts(
            track_id,
            float_core::TrackKind::Audio,
            "Render worker test",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            project.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        (project, track_id)
    }

    #[test]
    fn approved_undo_rejects_a_newer_history_revision() {
        let service =
            EngineService::new(CommandBus::new(empty_project()), PlaybackMedia::new(), 16).unwrap();
        let (service, runtime) = EngineServiceThread::spawn(service).unwrap();
        let policy = CommandPolicy::new(
            PermissionLevel::ExecuteSafe,
            true,
            false,
            vec![float_core::CommandKind::DeleteTrack],
            16,
        );
        let add_track = |id| {
            Batch::new(
                "Add track",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: TrackId::from_uuid(uuid::Uuid::from_u128(id)),
                    kind: float_core::TrackKind::Audio,
                    name: format!("Track {id}"),
                })],
            )
        };
        service
            .apply_batch(add_track(0x901), service_user_context(1, policy.clone()))
            .unwrap();

        let approved_revision = service.snapshot().unwrap().revision().get();
        assert!(matches!(
            service.undo_at_revision(approved_revision, policy.clone(), false),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::Command(CommandError::ConfirmationRequired {
                    kind: Some(float_core::CommandKind::DeleteTrack),
                    ..
                })
            ))
        ));

        // This is a second committed edit while the native confirmation prompt is open.
        service
            .apply_batch(add_track(0x902), service_user_context(2, policy.clone()))
            .unwrap();
        assert!(matches!(
            service.undo_at_revision(approved_revision, policy.clone(), true),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::Command(CommandError::StaleHistoryMove {
                    expected,
                    current
                })
            )) if expected == approved_revision && current > expected
        ));

        let snapshot = service.snapshot().unwrap();
        assert_eq!(snapshot.revision().get(), approved_revision + 1);
        assert_eq!(snapshot.project().tracks().len(), 2);
        assert_eq!(snapshot.history().len(), 2);

        // Repeat the race on Redo: an intervening commit truncates the former redo target.
        let second_track = TrackId::from_uuid(uuid::Uuid::from_u128(0x902));
        service
            .apply_batch(
                Batch::new(
                    "Delete track",
                    vec![Command::DeleteTrack(float_core::DeleteTrack {
                        track: second_track,
                    })],
                ),
                service_user_context(3, policy.clone()).with_confirmation(true),
            )
            .unwrap();
        service.undo(policy.clone(), true).unwrap();
        let approved_redo_revision = service.snapshot().unwrap().revision().get();
        assert!(matches!(
            service.redo_at_revision(approved_redo_revision, policy.clone(), false),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::Command(CommandError::ConfirmationRequired {
                    kind: Some(float_core::CommandKind::DeleteTrack),
                    ..
                })
            ))
        ));
        service
            .apply_batch(add_track(0x903), service_user_context(4, policy.clone()))
            .unwrap();
        assert!(matches!(
            service.redo_at_revision(approved_redo_revision, policy, true),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::Command(CommandError::StaleHistoryMove {
                    expected,
                    current
                })
            )) if expected == approved_redo_revision && current > expected
        ));
        let snapshot = service.snapshot().unwrap();
        assert_eq!(snapshot.project().tracks().len(), 3);
        assert_eq!(snapshot.history().len(), 3);

        drop(runtime);
        service.shutdown().unwrap();
    }

    #[test]
    fn grouped_entries_undo_and_redo_as_one_revision_step_with_approval() {
        let (project, track) = project_with_track();
        let service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let (service, runtime) = EngineServiceThread::spawn(service).unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        let group = float_core::UndoGroup {
            id: uuid::Uuid::from_u128(0x9_201),
            label: "AI: tidy the mix".to_owned(),
        };
        let param = |label: &str, value: float_core::TrackParam| {
            Batch::new(
                label,
                vec![Command::SetTrackParam(float_core::SetTrackParam {
                    track,
                    value,
                })],
            )
        };
        for (timestamp, value) in [
            (
                1,
                float_core::TrackParam::Volume(float_core::Db::new(-3.0).unwrap()),
            ),
            (2, float_core::TrackParam::Mute(true)),
        ] {
            service
                .apply_batch(
                    param("Edit", value),
                    service_user_context(timestamp, policy.clone())
                        .with_undo_group(Some(group.clone())),
                )
                .unwrap();
        }
        let committed = service.snapshot().unwrap();
        let revision = committed.revision().get();
        assert_eq!(committed.history().len(), 2);

        assert!(matches!(
            service.undo_at_revision(revision - 1, policy.clone(), false),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::Command(CommandError::StaleHistoryMove { .. })
            ))
        ));
        service
            .undo_at_revision(revision, policy.clone(), false)
            .unwrap();
        let undone = service.snapshot().unwrap();
        assert_eq!(undone.revision().get(), revision + 1);
        assert!(undone.history().is_empty());
        assert_eq!(
            undone
                .redo_history()
                .iter()
                .map(HistoryEntry::id)
                .collect::<Vec<_>>(),
            committed
                .history()
                .iter()
                .map(HistoryEntry::id)
                .collect::<Vec<_>>()
        );
        assert!(
            undone
                .redo_history()
                .iter()
                .all(|entry| entry.undo_group() == Some(&group))
        );
        assert_eq!(undone.project().tracks()[0].volume(), float_core::Db::UNITY);
        assert!(!undone.project().tracks()[0].mute());

        service
            .redo_at_revision(revision + 1, policy, false)
            .unwrap();
        let redone = service.snapshot().unwrap();
        assert_eq!(redone.revision().get(), revision + 2);
        assert_eq!(redone.project(), committed.project());

        drop(runtime);
        service.shutdown().unwrap();
    }

    #[test]
    fn matching_offline_project_reuses_graph_and_compiler_change_rebuilds_it() {
        let project = empty_project();
        let media = PlaybackMedia::new();
        let compiler = GraphCompiler::new();
        let cache = Mutex::new(None);

        let first = with_offline_graph(&cache, &compiler, &project, &media, 3, |graph| {
            Ok(graph.generation())
        })
        .unwrap();
        let same = with_offline_graph(&cache, &compiler, &project, &media, 4, |graph| {
            Ok(graph.generation())
        })
        .unwrap();
        let changed = with_offline_graph(
            &cache,
            &compiler.clone().with_max_block_frames(256),
            &project,
            &media,
            5,
            |graph| Ok(graph.generation()),
        )
        .unwrap();

        assert_eq!(first, 3);
        assert_eq!(
            same, 4,
            "matching project reuses processors in a fresh graph"
        );
        assert_eq!(changed, 5);
    }

    #[test]
    fn service_preview_render_matches_direct_render_and_returns_draft() {
        let (project, _) = project_with_track();
        let service =
            EngineService::new(CommandBus::new(project.clone()), PlaybackMedia::new(), 16).unwrap();
        let direct = service.render_project(&project, 0, 257).unwrap();
        let (thread, rt) = EngineServiceThread::spawn(service).unwrap();
        let asynchronous = thread.render_current(0, 257).unwrap();
        assert_eq!(asynchronous, direct);

        let draft = thread
            .render_draft(
                Batch::new(
                    "preview added track",
                    vec![Command::AddTrack(float_core::AddTrack {
                        id: TrackId::from_uuid(uuid::Uuid::from_u128(0x9_105)),
                        kind: float_core::TrackKind::Audio,
                        name: "Draft track".into(),
                    })],
                ),
                ApplyContext::propose(
                    Actor::User,
                    Timestamp::new(1),
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                ),
                0,
                257,
            )
            .unwrap();
        assert_eq!(draft.0.project().tracks().len(), 2);
        assert_eq!(draft.1, direct);
        assert_eq!(thread.snapshot().unwrap().project().tracks().len(), 1);
        drop(rt);
        thread.shutdown().unwrap();
    }

    #[test]
    fn blocked_preview_worker_does_not_block_service_and_rejects_full_queue() {
        use std::sync::mpsc;
        use std::time::Instant;

        let (project, track_id) = project_with_track();
        let service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let offline_graph = Arc::clone(&service.offline_graph);
        let (thread, rt) = EngineServiceThread::spawn(service).unwrap();
        let thread = Arc::new(thread);
        let cache_guard = offline_graph.lock().unwrap();

        let (first_response, first_result) = mpsc::sync_channel(1);
        thread
            .requests
            .send(ServiceRequest::RenderCurrent {
                start_sample: 0,
                end_sample: 128,
                started: None,
                response: first_response,
            })
            .unwrap();
        let (snapshot_response, snapshot_result) = mpsc::sync_channel(1);
        thread
            .requests
            .send(ServiceRequest::Snapshot {
                response: snapshot_response,
            })
            .unwrap();
        assert_eq!(
            snapshot_result
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .revision(),
            ProjectRevision::default()
        );

        let (render_results, render_result_rx) = mpsc::channel();
        let mut render_handles = Vec::new();
        for _ in 0..8 {
            let service_thread = Arc::clone(&thread);
            let results = render_results.clone();
            render_handles.push(thread::spawn(move || {
                let result = service_thread.render_current(0, 128);
                let _ = results.send(result);
            }));
        }
        drop(render_results);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut busy_seen = false;
        let mut received_render_results = 0;
        while Instant::now() < deadline && !busy_seen {
            if let Ok(result) = render_result_rx.recv_timeout(Duration::from_millis(50)) {
                received_render_results += 1;
                busy_seen = matches!(
                    result,
                    Err(EngineServiceThreadError::Service(
                        EngineServiceError::OfflineRenderBusy
                    ))
                );
            }
        }
        assert!(busy_seen, "full offline render queue must fail promptly");

        let (query_response, query_result) = mpsc::sync_channel(1);
        thread
            .requests
            .send(ServiceRequest::Snapshot {
                response: query_response,
            })
            .unwrap();
        assert_eq!(
            query_result
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .revision(),
            ProjectRevision::default()
        );

        let (commit_response, commit_result) = mpsc::sync_channel(1);
        thread
            .requests
            .send(ServiceRequest::Apply {
                batch: Batch::new(
                    "commit during offline preview",
                    vec![Command::SetTrackParam(float_core::SetTrackParam {
                        track: track_id,
                        value: TrackParam::Mute(true),
                    })],
                ),
                context: ApplyContext::execute(
                    Actor::User,
                    Timestamp::new(2),
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                ),
                response: commit_response,
            })
            .unwrap();
        assert_eq!(
            commit_result
                .recv_timeout(Duration::from_secs(1))
                .unwrap()
                .unwrap()
                .revision(),
            ProjectRevision::new(1)
        );

        drop(cache_guard);
        assert!(
            first_result
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .is_ok()
        );
        for _ in received_render_results..render_handles.len() {
            let _ = render_result_rx
                .recv_timeout(Duration::from_secs(2))
                .unwrap();
        }
        for handle in render_handles {
            handle.join().unwrap();
        }
        drop(rt);
        match Arc::try_unwrap(thread) {
            Ok(thread) => thread.shutdown().unwrap(),
            Err(_) => panic!("render test retained a Service thread handle"),
        };
    }

    #[test]
    fn shutdown_drains_waiting_and_queued_preview_renders_before_runtime_teardown() {
        use std::sync::mpsc;

        let service =
            EngineService::new(CommandBus::new(empty_project()), PlaybackMedia::new(), 16).unwrap();
        let offline_graph = Arc::clone(&service.offline_graph);
        let (thread, rt) = EngineServiceThread::spawn(service).unwrap();
        let thread = Arc::new(thread);
        let cache_guard = offline_graph.lock().unwrap();

        let (started_sender, started_receiver) = mpsc::sync_channel(1);
        let (first_response, first_result) = mpsc::sync_channel(1);
        thread
            .requests
            .send(ServiceRequest::RenderCurrent {
                start_sample: 0,
                end_sample: 128,
                started: Some(started_sender),
                response: first_response,
            })
            .unwrap();
        started_receiver
            .recv_timeout(Duration::from_secs(1))
            .expect("worker did not start the first render");

        let (second_response, second_result) = mpsc::sync_channel(1);
        thread
            .requests
            .send(ServiceRequest::RenderCurrent {
                start_sample: 128,
                end_sample: 256,
                started: None,
                response: second_response,
            })
            .unwrap();
        let (snapshot_response, snapshot_result) = mpsc::sync_channel(1);
        thread
            .requests
            .send(ServiceRequest::Snapshot {
                response: snapshot_response,
            })
            .unwrap();
        snapshot_result
            .recv_timeout(Duration::from_secs(1))
            .expect("Service must remain responsive while the worker waits on the cache");

        drop(rt);
        let shutdown_thread = Arc::clone(&thread);
        let (shutdown_done, shutdown_result) = mpsc::sync_channel(1);
        let shutdown_handle = thread::spawn(move || {
            let result = shutdown_thread.shutdown_shared();
            let _ = shutdown_done.send(result);
        });
        assert!(
            shutdown_result
                .recv_timeout(Duration::from_millis(100))
                .is_err(),
            "shutdown must wait while the offline worker owns a queued render"
        );

        drop(cache_guard);
        assert!(
            first_result
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .is_ok()
        );
        assert!(
            second_result
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .is_ok()
        );
        shutdown_result
            .recv_timeout(Duration::from_secs(2))
            .expect("service shutdown must complete after queued renders drain")
            .unwrap();
        shutdown_handle.join().unwrap();
        assert!(Arc::try_unwrap(thread).is_ok());
    }

    #[test]
    fn unrelated_offline_edit_retains_foreign_processor_but_parameter_change_replaces_it() {
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Foreign test processor",
            0,
        );
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::new_v4()),
            float_core::TrackKind::Audio,
            "FX",
            Vec::new(),
            vec![effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let empty = empty_project();
        let project = Project::new(
            empty.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let media = PlaybackMedia::new();
        let compiler = GraphCompiler::new();
        let cache = Mutex::new(None);
        let first = with_offline_graph(&cache, &compiler, &project, &media, 1, |graph| {
            Ok(graph.native_plugin_editor(instance).unwrap())
        })
        .unwrap();
        let mut bus = CommandBus::new(project);
        let ctx = service_user_context(
            0,
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
        );
        bus.apply_batch(
            Batch::new(
                "unrelated track",
                vec![Command::AddTrack(float_core::AddTrack {
                    id: TrackId::from_uuid(uuid::Uuid::new_v4()),
                    kind: float_core::TrackKind::Audio,
                    name: "New audio".into(),
                })],
            ),
            ctx.clone(),
        )
        .unwrap();
        let same = with_offline_graph(&cache, &compiler, bus.project(), &media, 2, |graph| {
            Ok(graph.native_plugin_editor(instance).unwrap())
        })
        .unwrap();
        assert!(
            first.same_processor(&same),
            "unrelated edits must not respawn offline plug-ins"
        );
        bus.apply_batch(
            Batch::new(
                "parameter",
                vec![Command::SetEffectParam(float_core::SetEffectParam {
                    instance,
                    param_id: "vst3:0".into(),
                    value: 0.5,
                })],
            ),
            ctx,
        )
        .unwrap();
        let changed = with_offline_graph(&cache, &compiler, bus.project(), &media, 3, |graph| {
            Ok(graph.native_plugin_editor(instance).unwrap())
        })
        .unwrap();
        assert!(
            !first.same_processor(&changed),
            "changed foreign state must not be adopted"
        );
    }

    #[test]
    fn snapshots_share_metadata_and_history_until_graph_or_revision_changes() {
        let mut service =
            EngineService::new(CommandBus::new(empty_project()), PlaybackMedia::new(), 16).unwrap();
        let first = service.snapshot();
        let second = service.snapshot();
        assert!(Arc::ptr_eq(
            &first.plugin_parameters,
            &second.plugin_parameters
        ));
        assert!(Arc::ptr_eq(&first.history, &second.history));
        assert!(Arc::ptr_eq(&first.history, &service.bus.shared_history()));
        service
            .apply_batch(
                Batch::new(
                    "add",
                    vec![Command::AddTrack(float_core::AddTrack {
                        id: TrackId::from_uuid(uuid::Uuid::new_v4()),
                        kind: float_core::TrackKind::Audio,
                        name: "Audio".into(),
                    })],
                ),
                service_user_context(
                    0,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                ),
            )
            .unwrap();
        let changed = service.snapshot();
        assert!(!Arc::ptr_eq(
            &second.plugin_parameters,
            &changed.plugin_parameters
        ));
        assert!(!Arc::ptr_eq(&second.history, &changed.history));
        assert!(!Arc::ptr_eq(&second.history, &service.bus.shared_history()));
        assert!(
            first.history.is_empty(),
            "retained snapshots must remain immutable"
        );
        assert_eq!(changed.history.len(), 1);
        service.shutdown().unwrap();
    }

    #[test]
    fn plugin_parameter_metadata_cache_survives_in_place_parameter_commit() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x910));
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x911)),
            float_core::TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![float_core::EffectInstance::new(
                instance,
                float_core::PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: "dev.floatdaw.sandbox-gain-test".into(),
                },
                "Sandbox gain",
                0,
            )],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let empty = empty_project();
        let project = Project::new(
            empty.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let before = service.snapshot();
        assert!(before.plugin_parameters().contains_key(&instance));
        let old_metadata = Arc::clone(&before.plugin_parameters);
        let graph_generation = before.graph_generation();

        service
            .apply_batch(
                Batch::new(
                    "set foreign parameter",
                    vec![Command::SetEffectParam(float_core::SetEffectParam {
                        instance,
                        param_id: "vst3:0".into(),
                        value: 0.5,
                    })],
                ),
                service_user_context(
                    1,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                ),
            )
            .unwrap();

        let after = service.snapshot();
        assert_eq!(after.graph_generation(), graph_generation);
        assert!(Arc::ptr_eq(&old_metadata, &after.plugin_parameters));
        assert_eq!(
            after.project().tracks()[0].chain()[0]
                .params()
                .get("vst3:0"),
            Some(&0.5),
        );
        service.shutdown().unwrap();
    }

    #[test]
    fn mixed_structural_parameter_commit_and_undo_redo_reuse_foreign_processor() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x917));
        let mut effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Foreign",
            0,
        );
        effect.set_param("vst3:0".into(), 0.25);
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x918)),
            float_core::TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let empty = empty_project();
        let project = Project::new(
            empty.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let original = service.runtime.native_plugin_editor(instance).unwrap();
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);

        service
            .apply_batch(
                Batch::new(
                    "structural edit and parameter update",
                    vec![
                        Command::AddTrack(float_core::AddTrack {
                            id: TrackId::from_uuid(uuid::Uuid::from_u128(0x919)),
                            kind: float_core::TrackKind::Audio,
                            name: "New audio".into(),
                        }),
                        Command::SetEffectParam(float_core::SetEffectParam {
                            instance,
                            param_id: "vst3:0".into(),
                            value: 0.5,
                        }),
                        Command::SetEffectEnabled(float_core::SetEffectEnabled {
                            instance,
                            enabled: false,
                        }),
                    ],
                ),
                service_user_context(1, policy.clone()).with_confirmation(true),
            )
            .unwrap();
        let after_commit = service.runtime.native_plugin_editor(instance).unwrap();
        assert!(original.same_processor(&after_commit));
        assert_eq!(
            service.project().tracks()[0].chain()[0]
                .params()
                .get("vst3:0"),
            Some(&0.5)
        );
        assert!(!service.project().tracks()[0].chain()[0].enabled());

        service.undo(&policy, true).unwrap();
        let after_undo = service.runtime.native_plugin_editor(instance).unwrap();
        assert!(original.same_processor(&after_undo));
        assert_eq!(
            service.project().tracks()[0].chain()[0]
                .params()
                .get("vst3:0"),
            Some(&0.25)
        );
        assert!(service.project().tracks()[0].chain()[0].enabled());

        service.redo(&policy, true).unwrap();
        let after_redo = service.runtime.native_plugin_editor(instance).unwrap();
        assert!(original.same_processor(&after_redo));
        assert_eq!(
            service.project().tracks()[0].chain()[0]
                .params()
                .get("vst3:0"),
            Some(&0.5)
        );
        assert!(!service.project().tracks()[0].chain()[0].enabled());
        service.shutdown().unwrap();
    }

    #[test]
    fn explicit_same_preset_reload_recreates_only_its_foreign_processor() {
        let target = InstanceId::from_uuid(uuid::Uuid::from_u128(0x92a));
        let unaffected = InstanceId::from_uuid(uuid::Uuid::from_u128(0x92b));
        let effects = [target, unaffected]
            .into_iter()
            .map(|id| {
                float_core::EffectInstance::new(
                    id,
                    float_core::PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: "dev.floatdaw.sandbox-gain-test".into(),
                    },
                    "Gain",
                    0,
                )
            })
            .collect();
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x92c)),
            float_core::TrackKind::Audio,
            "Reload",
            Vec::new(),
            effects,
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let base = empty_project();
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new_with_project_dir(
            CommandBus::new(project),
            PlaybackMedia::new(),
            16,
            dir.path(),
        )
        .unwrap();
        service.save_project(dir.path(), "test").unwrap();
        let hash = service.project().tracks()[0].chain()[0]
            .state_ref()
            .unwrap()
            .hash
            .clone();
        let before = service.runtime.native_plugin_editor(target).unwrap();
        let other = service.runtime.native_plugin_editor(unaffected).unwrap();
        service
            .apply_batch(
                Batch::new(
                    "Explicit reload",
                    vec![Command::LoadPluginPreset(LoadPluginPreset {
                        instance: target,
                        preset_ref: hash.clone(),
                        clear_parameter_overrides: true,
                    })],
                ),
                service_user_context(
                    20,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                ),
            )
            .unwrap();
        assert!(
            !before.same_processor(&service.runtime.native_plugin_editor(target).unwrap()),
            "An explicit reload must restore even when the committed state reference is unchanged; vendor UI may have changed live opaque state."
        );
        assert!(other.same_processor(&service.runtime.native_plugin_editor(unaffected).unwrap()));
        assert_eq!(
            service.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            hash
        );
        assert_eq!(service.bus.history().len(), 1);
        service.shutdown().unwrap();
    }

    /// Saved A -> unsaved opaque B -> load C must not silently drop B. Without a
    /// project directory B cannot be captured, so the load needs the same explicit
    /// confirmation as removing the processor, and refusal leaves no trace.
    #[test]
    fn preset_load_over_unsaved_opaque_state_requires_confirmation_when_uncapturable() {
        let target = InstanceId::from_uuid(uuid::Uuid::from_u128(0x92d));
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x92e)),
            float_core::TrackKind::Audio,
            "Unsaved",
            Vec::new(),
            vec![float_core::EffectInstance::new(
                target,
                float_core::PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: "dev.floatdaw.sandbox-gain-test".into(),
                },
                "Gain",
                0,
            )],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let base = empty_project();
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let load = Batch::new(
            "Load C",
            vec![Command::LoadPluginPreset(LoadPluginPreset {
                instance: target,
                preset_ref: "fixture-preset-c".into(),
                clear_parameter_overrides: true,
            })],
        );
        let before = service.runtime.native_plugin_editor(target).unwrap();
        // A settled opaque vendor change that no project command recorded.
        assert!(before.chain.acknowledge_editor_external_state_change(0));
        let snapshot = service.snapshot();

        let error = service
            .apply_batch(
                load.clone(),
                service_user_context(
                    20,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                ),
            )
            .unwrap_err();
        assert!(
            matches!(
                error,
                EngineServiceError::Command(CommandError::ConfirmationRequired { .. })
            ),
            "{error:?}"
        );
        assert_eq!(service.project(), snapshot.project());
        assert_eq!(service.revision(), snapshot.revision());
        assert!(service.bus.history().is_empty());
        assert!(before.same_processor(&service.runtime.native_plugin_editor(target).unwrap()));

        // The refusal names a real target, so the approved retry can proceed.
        service
            .apply_batch(
                load,
                service_user_context(
                    21,
                    CommandPolicy::for_level(
                        PermissionLevel::ExecuteDestructiveRequiresConfirm,
                        16,
                    ),
                )
                .with_confirmation(true),
            )
            .unwrap();
        assert_eq!(
            service.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash,
            "fixture-preset-c"
        );
        assert_eq!(service.bus.history().len(), 1);
        drop(before);
        service.shutdown().unwrap();
    }

    #[test]
    fn full_foreign_parameter_queue_recreates_only_the_unapplied_target() {
        let target = InstanceId::from_uuid(uuid::Uuid::from_u128(0x920));
        let unaffected = InstanceId::from_uuid(uuid::Uuid::from_u128(0x921));
        let mut target_effect = float_core::EffectInstance::new(
            target,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Target",
            0,
        );
        target_effect.set_param("vst3:1".into(), 0.25);
        let unaffected_effect = float_core::EffectInstance::new(
            unaffected,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Unaffected",
            1,
        );
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x922)),
            float_core::TrackKind::Audio,
            "Foreign effects",
            Vec::new(),
            vec![target_effect, unaffected_effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let empty = empty_project();
        let project = Project::new(
            empty.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let original_target = service.runtime.native_plugin_editor(target).unwrap();
        let original_unaffected = service.runtime.native_plugin_editor(unaffected).unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);

        for value in 0..256 {
            service
                .apply_batch(
                    Batch::new(
                        "fill sandbox parameter event ring",
                        vec![Command::SetEffectParam(float_core::SetEffectParam {
                            instance: target,
                            param_id: "vst3:1".into(),
                            value: value as f64 / 255.0,
                        })],
                    ),
                    service_user_context(i64::from(value) + 1, policy.clone()),
                )
                .unwrap();
        }

        let rebuilt_target = service.runtime.native_plugin_editor(target).unwrap();
        let retained_unaffected = service.runtime.native_plugin_editor(unaffected).unwrap();
        assert!(!original_target.same_processor(&rebuilt_target));
        assert!(original_unaffected.same_processor(&retained_unaffected));
        assert_eq!(
            service.project().tracks()[0].chain()[0]
                .params()
                .get("vst3:1"),
            Some(&(255.0 / 255.0))
        );
        service.shutdown().unwrap();
    }

    #[test]
    fn track_mix_commit_undo_redo_do_not_replay_full_foreign_parameter_queues() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x940));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x941));
        let mut effect = float_core::EffectInstance::new(
            instance,
            float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "dev.floatdaw.sandbox-gain-test".into(),
            },
            "Drums",
            0,
        );
        effect.set_param("vst3:1".into(), 0.25);
        let track = float_core::Track::from_parts(
            track_id,
            float_core::TrackKind::Audio,
            "Drums",
            Vec::new(),
            vec![effect],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let base = empty_project();
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let editor = service.runtime.native_plugin_editor(instance).unwrap();
        let mut queue_saturated = false;
        for _ in 0..=float_plugin_sandbox::MAX_BLOCK_PARAM_EVENTS {
            if !editor
                .chain
                .push_parameter_event(float_plugin_sandbox::SandboxParameterEvent {
                    sample_offset: 0,
                    parameter_id: 1,
                    value: 0.75,
                })
            {
                queue_saturated = true;
                break;
            }
        }
        assert!(
            queue_saturated,
            "test must saturate the foreign parameter queue"
        );

        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        let initial_generation = service.runtime.graph_generation();
        service
            .apply_batch(
                Batch::new(
                    "set Drums gain",
                    vec![Command::SetTrackParam(float_core::SetTrackParam {
                        track: track_id,
                        value: TrackParam::Volume(float_core::Db::new(-4.0).unwrap()),
                    })],
                ),
                service_user_context(10, policy.clone()),
            )
            .unwrap();
        assert_eq!(service.runtime.graph_generation(), initial_generation);
        assert!(editor.same_processor(&service.runtime.native_plugin_editor(instance).unwrap()));
        assert_eq!(service.project().tracks()[0].volume().get(), -4.0);
        assert_eq!(
            service.runtime.track_mix_gain_for_test(track_id),
            Some(-4.0)
        );

        service.undo(&policy, true).unwrap();
        assert_eq!(service.runtime.graph_generation(), initial_generation);
        assert!(editor.same_processor(&service.runtime.native_plugin_editor(instance).unwrap()));
        assert_eq!(service.project().tracks()[0].volume().get(), 0.0);
        assert_eq!(service.runtime.track_mix_gain_for_test(track_id), Some(0.0));

        service.redo(&policy, true).unwrap();
        assert_eq!(service.runtime.graph_generation(), initial_generation);
        assert!(editor.same_processor(&service.runtime.native_plugin_editor(instance).unwrap()));
        assert_eq!(service.project().tracks()[0].volume().get(), -4.0);
        assert_eq!(
            service.runtime.track_mix_gain_for_test(track_id),
            Some(-4.0)
        );

        // A structural history entry must still publish a replacement graph.
        let structural_policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16);
        service
            .apply_batch(
                Batch::new(
                    "add audio track",
                    vec![Command::AddTrack(float_core::AddTrack {
                        id: TrackId::from_uuid(uuid::Uuid::from_u128(0x942)),
                        kind: float_core::TrackKind::Audio,
                        name: "New track".into(),
                    })],
                ),
                service_user_context(11, structural_policy.clone()).with_confirmation(true),
            )
            .unwrap();
        let structural_generation = service.runtime.graph_generation();
        assert_eq!(structural_generation, initial_generation + 1);
        service.undo(&structural_policy, true).unwrap();
        assert_eq!(
            service.runtime.graph_generation(),
            structural_generation + 1
        );
        service.shutdown().unwrap();
    }

    #[test]
    fn clip_gain_commit_undo_redo_update_the_existing_graph() {
        let base = empty_project();
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x943));
        let clip_id = float_core::ClipId::from_uuid(uuid::Uuid::from_u128(0x944));
        let beat_len = float_core::BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap();
        let clip = float_core::Clip::new(
            clip_id,
            float_core::ClipPlacement::Musical {
                start: float_core::BeatTick::ZERO,
            },
            float_core::ClipExtent::Musical { len: beat_len },
            float_core::ClipContent::Midi(float_core::MidiClipContent {
                notes: Vec::new(),
                events: Vec::new(),
                local_start: float_core::BeatTick::ZERO,
                local_len: beat_len,
            }),
            float_core::ClipFades::default(),
            float_core::Db::UNITY,
        )
        .unwrap();
        let track = float_core::Track::with_clips(
            track_id,
            float_core::TrackKind::Midi,
            "MIDI",
            vec![clip],
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            base.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let generation = service.runtime.graph_generation();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service
            .apply_batch(
                Batch::new(
                    "set clip gain",
                    vec![Command::SetClipGain(float_core::SetClipGain {
                        clip: clip_id,
                        gain: float_core::Db::new(-6.0).unwrap(),
                    })],
                ),
                service_user_context(20, policy.clone()),
            )
            .unwrap();
        assert_eq!(service.runtime.graph_generation(), generation);
        assert_eq!(service.project().tracks()[0].clips()[0].gain.get(), -6.0);

        service.undo(&policy, true).unwrap();
        assert_eq!(service.runtime.graph_generation(), generation);
        assert_eq!(service.project().tracks()[0].clips()[0].gain.get(), 0.0);

        service.redo(&policy, true).unwrap();
        assert_eq!(service.runtime.graph_generation(), generation);
        assert_eq!(service.project().tracks()[0].clips()[0].gain.get(), -6.0);
        service.shutdown().unwrap();
    }

    #[test]
    fn unavailable_foreign_state_does_not_block_save_or_autosave() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x914));
        let healthy_instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x916));
        let plugin_id = "dev.floatdaw.missing-save-test";
        let healthy_plugin_id = "dev.floatdaw.sandbox-gain-test";
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x915)),
            float_core::TrackKind::Audio,
            "Unavailable foreign",
            Vec::new(),
            vec![
                float_core::EffectInstance::new(
                    healthy_instance,
                    float_core::PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: healthy_plugin_id.into(),
                    },
                    "Healthy plug-in",
                    0,
                ),
                float_core::EffectInstance::new(
                    instance,
                    float_core::PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: plugin_id.into(),
                    },
                    "Missing plug-in",
                    0,
                ),
            ],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let empty = empty_project();
        let project = Project::new(
            empty.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let prior_ref =
            float_persist::store_plugin_state(directory.path(), b"last-known-state").unwrap();
        let mut bus = CommandBus::new(project);
        bus.apply_batch(
            Batch::new(
                "seed last known plug-in state",
                vec![Command::LoadPluginPreset(LoadPluginPreset {
                    instance,
                    preset_ref: prior_ref.hash.clone(),
                    clear_parameter_overrides: false,
                })],
            ),
            service_user_context(
                0,
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap();
        let mut service = EngineService::new_with_plugin_exclusions(
            bus,
            PlaybackMedia::new(),
            16,
            directory.path(),
            vec![format!("vst3:{plugin_id}")],
        )
        .unwrap();

        let saved = service.save_project(directory.path(), "test").unwrap();
        assert!(saved.plugin_state_capture_incomplete);
        assert!(!saved.plugin_state_capture_deferred);
        // The healthy instance was captured and committed in the same save.
        assert!(
            service.project().tracks()[0].chain()[0]
                .state_ref()
                .is_some()
        );
        assert_eq!(
            service.project().tracks()[0].chain()[1]
                .state_ref()
                .unwrap()
                .hash,
            prior_ref.hash,
        );

        let autosave = service
            .autosave_project(directory.path(), "test", 1, 2)
            .unwrap();
        assert!(
            autosave.exists(),
            "timeline autosave should still be written"
        );
        assert_eq!(
            service.project().tracks()[0].chain()[1]
                .state_ref()
                .unwrap()
                .hash,
            prior_ref.hash,
        );
        service.shutdown().unwrap();
    }

    #[test]
    fn plugin_reinstantiation_refuses_while_export_owns_offline_cache() {
        let mut service =
            EngineService::new(CommandBus::new(empty_project()), PlaybackMedia::new(), 16).unwrap();
        let revision = service.revision();
        let offline_graph = Arc::clone(&service.offline_graph);
        let cache_guard = offline_graph.lock().unwrap();

        assert!(matches!(
            service.reinstantiate_plugins(),
            Err(EngineServiceError::OfflineRenderBusy)
        ));
        assert_eq!(service.revision(), revision);
        drop(cache_guard);
        service.shutdown().unwrap();
    }

    #[test]
    fn saving_during_playback_defers_foreign_state_without_stopping_transport() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x912));
        let track = float_core::Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x913)),
            float_core::TrackKind::Audio,
            "Foreign",
            Vec::new(),
            vec![float_core::EffectInstance::new(
                instance,
                float_core::PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: "dev.floatdaw.sandbox-gain-test".into(),
                },
                "Sandbox gain",
                0,
            )],
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let empty = empty_project();
        let project = Project::new(
            empty.meta().clone(),
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let foreign_dir = tempfile::tempdir().unwrap();
        let mut foreign = EngineService::new_with_project_dir(
            CommandBus::new(project),
            PlaybackMedia::new(),
            16,
            foreign_dir.path(),
        )
        .unwrap();

        foreign.transport().play();
        let playing_save = foreign.save_project(foreign_dir.path(), "test").unwrap();
        assert!(playing_save.plugin_state_capture_deferred);
        assert!(foreign.transport().is_playing());

        foreign.transport().stop();
        let live_processor = foreign.runtime.native_plugin_editor(instance).unwrap();
        let stopped_save = foreign.save_project(foreign_dir.path(), "test").unwrap();
        assert!(!stopped_save.plugin_state_capture_deferred);
        assert!(!stopped_save.plugin_state_capture_incomplete);
        assert!(
            foreign.project().tracks()[0].chain()[0]
                .state_ref()
                .is_some()
        );
        assert!(
            live_processor.same_processor(&foreign.runtime.native_plugin_editor(instance).unwrap())
        );
        assert_eq!(foreign.bus.history_cursor(), 0);
        assert!(foreign.bus.history().is_empty());
        let capture_audit = float_persist::read_history_log(foreign_dir.path());
        assert_eq!(capture_audit.records.len(), 1);
        assert_eq!(capture_audit.records[0].label, "Capture live plug-in state");
        assert_eq!(capture_audit.records[0].entry_id, 1);
        foreign.shutdown().unwrap();

        let mut ordinary =
            EngineService::new(CommandBus::new(empty_project()), PlaybackMedia::new(), 16).unwrap();
        let ordinary_dir = tempfile::tempdir().unwrap();
        ordinary.transport().play();
        let ordinary_save = ordinary.save_project(ordinary_dir.path(), "test").unwrap();
        assert!(!ordinary_save.plugin_state_capture_deferred);
        assert!(ordinary.transport().is_playing());
        ordinary.shutdown().unwrap();
    }
}

#[cfg(test)]
mod proposal_reuse_tests {
    use super::*;
    use float_core::{
        AddTrack, EffectInstance, MixerState, PluginId, ProjectId, ProjectMeta, TimeSignature,
        Track, TrackKind, TrackMixState,
    };

    fn context() -> ApplyContext {
        ApplyContext::propose(
            Actor::User,
            Timestamp::new(10),
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
        )
    }

    #[test]
    fn a_corrective_batch_recovers_a_dynamic_pdc_capacity_failure() {
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x9f01));
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x9f02));
        let synth_instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x9f05));
        let effect = EffectInstance::new(
            instance,
            PluginId {
                backend: PluginBackendKind::BuiltIn,
                id: "float.comp".into(),
            },
            "latency fixture",
            0,
        );
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Audio",
            vec![],
            vec![effect],
            vec![],
            TrackMixState::default(),
        );
        let synth = Track::from_parts(
            TrackId::from_uuid(uuid::Uuid::from_u128(0x9f06)),
            TrackKind::Midi,
            "Synth",
            vec![],
            vec![EffectInstance::new(
                synth_instance,
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.synth".into(),
                },
                "Synth",
                0,
            )],
            vec![],
            TrackMixState::default(),
        );
        let sample_rate = 48_000;
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x9f03)),
                sample_rate,
                float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![
                track,
                synth,
                Track::new(
                    TrackId::from_uuid(uuid::Uuid::from_u128(0x9f04)),
                    TrackKind::Audio,
                    "Direct",
                ),
            ],
            MixerState::default(),
            vec![],
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        assert!(
            service
                .runtime
                .inject_reported_latency_for_test(instance, 65_537)
        );
        assert!(matches!(
            service.runtime.pdc_failure(),
            Some(GraphCompileError::PdcCapacityExceeded {
                required_frames: 65_537,
                capacity_frames: 65_536
            })
        ));
        let mut rt = service.take_rt_processor().unwrap();
        assert!(service.trigger_instrument_note(synth_instance, 60, 110));
        assert!(service.transport().play());
        let mut output = [1.0_f32; 256];
        rt.process(&mut output);
        assert!(
            output.iter().all(|sample| *sample == 0.0),
            "failed PDC callbacks must be deterministic silence"
        );
        let revision = service.revision();
        let generation = service.runtime.graph_generation();
        let batch = Batch::new(
            "Remove latency fault",
            vec![Command::RemoveEffect(float_core::RemoveEffect {
                track: track_id,
                instance,
            })],
        );
        let context = ApplyContext::execute(
            Actor::User,
            Timestamp::new(11),
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 16),
        )
        .with_confirmation(true);
        let result = service
            .apply_batch(batch, context)
            .expect("the user must be able to repair a failed graph");
        assert_eq!(result.revision().get(), revision.get() + 1);
        assert_eq!(service.runtime.pdc_failure(), None);
        assert_eq!(service.runtime.graph_generation(), generation + 1);
        output.fill(0.0);
        rt.process(&mut output);
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert!(output.iter().any(|sample| sample.abs() > 1.0e-6));
        assert!(service.transport().position() > 0);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    fn proposal_reuses_exact_foreign_instance_without_committing_builtin_changes() {
        let foreign_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0x901));
        let builtin_id = InstanceId::from_uuid(uuid::Uuid::from_u128(0x902));
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0x903));
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Plugin track",
            Vec::new(),
            vec![
                EffectInstance::new(
                    foreign_id,
                    PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: "dev.floatdaw.sandbox-gain-test".into(),
                    },
                    "Foreign test processor",
                    0,
                ),
                EffectInstance::new(
                    builtin_id,
                    PluginId {
                        backend: PluginBackendKind::BuiltIn,
                        id: "float.reverb".into(),
                    },
                    "Built-in reverb",
                    1,
                ),
            ],
            Vec::new(),
            TrackMixState::default(),
        );
        let sample_rate = 48_000;
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x904)),
                sample_rate,
                float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![track],
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let mut service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let foreign_before = service
            .runtime
            .native_plugin_editor(foreign_id)
            .expect("foreign processor starts in the initial graph");
        let builtins_before = service.runtime.builtin_processor_pool(service.project());
        assert!(builtins_before.offers_builtin(builtin_id));

        let draft = service
            .propose_batch(
                Batch::new(
                    "validate unrelated structural edit",
                    vec![Command::AddTrack(AddTrack {
                        id: TrackId::from_uuid(uuid::Uuid::from_u128(0x905)),
                        kind: TrackKind::Audio,
                        name: "Draft track".into(),
                    })],
                ),
                context(),
            )
            .unwrap();

        let foreign_after = service
            .runtime
            .native_plugin_editor(foreign_id)
            .expect("live foreign processor remains published");
        assert!(foreign_before.same_processor(&foreign_after));
        assert!(
            service
                .runtime
                .builtin_processor_pool(service.project())
                .offers_builtin(builtin_id)
        );
        assert_eq!(service.project().tracks().len(), 1);
        assert_eq!(draft.project().tracks().len(), 2);
        service.shutdown().unwrap();
    }

    #[test]
    fn narrow_plugin_instance_query_pairs_existence_with_current_revision() {
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(uuid::Uuid::from_u128(0x906)),
                48_000,
                float_core::TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            Vec::new(),
            MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0x907));
        let service =
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap();
        let (thread, rt) = EngineServiceThread::spawn(service).unwrap();
        let result = thread.query_plugin_instance_revision(instance).unwrap();
        assert_eq!(result.revision, ProjectRevision::default());
        assert!(!result.exists);
        drop(rt);
        thread.shutdown().unwrap();
    }
}

/// Failures in the dedicated v3 §2 Audio Service thread façade.
#[derive(Debug, Error)]
pub enum EngineServiceThreadError {
    /// The service's single RT processor had already been detached.
    #[error("EngineService RT processor was already detached")]
    RtAlreadyDetached,
    /// The Service request or response channel disconnected.
    #[error("Audio Service thread disconnected")]
    Disconnected,
    /// The Service thread panicked during shutdown.
    #[error("Audio Service thread panicked")]
    Panicked,
    /// The underlying Service operation failed.
    #[error(transparent)]
    Service(#[from] EngineServiceError),
}

enum ServiceRequest {
    #[cfg(test)]
    CaptureCompletionFence {
        job: Arc<crate::plugin_capture::TestCaptureJob>,
        response: mpsc::SyncSender<bool>,
    },
    SetProjectEditsFrozen {
        frozen: bool,
        response: Option<mpsc::SyncSender<Result<(), EngineServiceError>>>,
    },
    SealProjectForHandoff {
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    Snapshot {
        response: mpsc::SyncSender<EngineSnapshot>,
    },
    OfflineSnapshot {
        response:
            mpsc::SyncSender<Result<(EngineSnapshot, OfflineSnapshotRenderer), EngineServiceError>>,
    },
    #[cfg(feature = "test-offline-render-admission")]
    ObserveNextOfflineRenderAdmission {
        notification: mpsc::SyncSender<()>,
    },
    QueryPluginBusLayouts {
        response: mpsc::SyncSender<PluginBusLayoutSnapshot>,
    },
    QueryPluginHealth {
        response: mpsc::SyncSender<Vec<PluginHealthSnapshot>>,
    },
    QueryPluginInstanceRevision {
        instance: InstanceId,
        response: mpsc::SyncSender<PluginInstanceRevision>,
    },
    SetPluginBlockFrames {
        frames: usize,
        response: mpsc::SyncSender<Result<bool, EngineServiceError>>,
    },
    QueryMasterMeter {
        response: mpsc::SyncSender<crate::MasterMeterSnapshot>,
    },
    QueryMasterSpectrum {
        response: mpsc::SyncSender<crate::MasterSpectrumSnapshot>,
    },
    QueryGainReductionMeters {
        response: mpsc::SyncSender<Vec<crate::GainReductionSnapshot>>,
    },
    Propose {
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<Draft, EngineServiceError>>,
    },
    ProposeAtRevision {
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<Draft, EngineServiceError>>,
    },
    Apply {
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    ApplyWithSnapshot {
        batch: Batch,
        expected_revision: Option<ProjectRevision>,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<(CommitResult, EngineSnapshot), EngineServiceError>>,
    },
    PreviewTrackParam {
        track: TrackId,
        value: TrackParam,
        response: mpsc::SyncSender<bool>,
    },
    PreviewEffectParameter {
        instance: InstanceId,
        parameter: String,
        value: f64,
        response: mpsc::SyncSender<bool>,
    },
    PreviewAutomationValue {
        target: AutomationTarget,
        value: f64,
        end: bool,
        response: mpsc::SyncSender<bool>,
    },
    TriggerInstrumentNote {
        instance: InstanceId,
        note: u8,
        velocity: u8,
        response: mpsc::SyncSender<bool>,
    },
    QueryInstanceMeters {
        instance: InstanceId,
        response: mpsc::SyncSender<Option<crate::InstanceMeterSnapshot>>,
    },
    ApplyAtRevision {
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    Import {
        importer: MediaImportService,
        source: PathBuf,
        media_id: MediaId,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<ImportedMedia, EngineServiceError>>,
    },
    ApplyImported {
        // Boxed: an ImportedMedia is far larger than any other request payload,
        // and every message in the channel would otherwise be sized for it.
        imported: Box<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    ApplyImportedMany {
        imported: Vec<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    ApplyImportedManyAtRevision {
        imported: Vec<ImportedMedia>,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    RegisterPeaks {
        media_id: MediaId,
        peaks: float_media::PeakPyramid,
        /// `true` when installed, `false` when rejected as stale.
        response: mpsc::SyncSender<bool>,
    },
    Undo {
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    UndoAtRevision {
        expected: u64,
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    Redo {
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    RedoAtRevision {
        expected: u64,
        policy: CommandPolicy,
        confirmed: bool,
        response: mpsc::SyncSender<Result<HistoryMoveResult, EngineServiceError>>,
    },
    SendEvent {
        block_frames: u32,
        event: BlockEvent,
        response: mpsc::SyncSender<Result<(), EventQueueError>>,
    },
    ReleaseLiveMidi {
        track: TrackId,
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    Save {
        project_dir: PathBuf,
        app_version: String,
        context: Option<ApplyContext>,
        expected_revision: Option<ProjectRevision>,
        response: mpsc::SyncSender<Result<EngineSaveResult, EngineServiceError>>,
    },
    Autosave {
        project_dir: PathBuf,
        base_manifest_hash: Option<String>,
        app_version: String,
        sequence: u64,
        max_generations: usize,
        response: mpsc::SyncSender<Result<EngineAutosaveResult, EngineServiceError>>,
    },
    QueryPeaks {
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
        response: mpsc::SyncSender<Option<PeakQueryResult>>,
    },
    QueryTrackMeters {
        response: mpsc::SyncSender<Vec<(float_core::TrackId, f32, f32)>>,
    },
    SubscribeRevision {
        subscriber: mpsc::Sender<ProjectRevision>,
    },
    RenderCurrent {
        start_sample: u64,
        end_sample: u64,
        started: Option<mpsc::SyncSender<()>>,
        response: mpsc::SyncSender<Result<OfflineRender, EngineServiceError>>,
    },
    RenderProject {
        project: Project,
        start_sample: u64,
        end_sample: u64,
        master_sum_target: Option<TrackId>,
        response: mpsc::SyncSender<Result<OfflineRender, EngineServiceError>>,
    },
    RenderDraft {
        batch: Batch,
        context: ApplyContext,
        start_sample: u64,
        end_sample: u64,
        response: mpsc::SyncSender<Result<(Draft, OfflineRender), EngineServiceError>>,
    },
    RecordCallbackTiming {
        timing: crate::CallbackTimingSummary,
        response: mpsc::SyncSender<()>,
    },
    NativePluginEditor {
        instance: InstanceId,
        response: mpsc::SyncSender<Option<crate::NativePluginEditor>>,
    },
    PluginEditorGestureContext {
        instance: InstanceId,
        parameter: String,
        expected_processor: crate::NativePluginEditor,
        response: mpsc::SyncSender<Result<PluginEditorGestureContext, EngineServiceError>>,
    },
    CommitPluginEditorGesture {
        fence: PluginEditorGestureFence,
        value: f64,
        context: ApplyContext,
        response: mpsc::SyncSender<Result<CommitResult, EngineServiceError>>,
    },
    ReinstantiatePlugins {
        instance: Option<InstanceId>,
        response: mpsc::SyncSender<Result<ProjectRevision, EngineServiceError>>,
    },
    UpdateSampleRate {
        sample_rate: u32,
        response: mpsc::SyncSender<Result<ProjectRevision, EngineServiceError>>,
    },
    Collect,
    RuntimeMetrics {
        response: mpsc::SyncSender<RuntimeMetrics>,
    },
    RecordPreference {
        intent_id: float_core::CreativeIntentId,
        action: float_core::PreferenceAction,
        timestamp_ms: i64,
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    Shutdown {
        response: mpsc::SyncSender<Result<RuntimeMetrics, EngineServiceError>>,
    },
    ExportAudio {
        config: ExportConfig,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    ExportAudioStrict {
        config: ExportConfig,
        readiness_override_evidence: Option<String>,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    CancelExport {
        response: mpsc::SyncSender<bool>,
    },
    SetExportManifestDir {
        dir: PathBuf,
        response: mpsc::SyncSender<()>,
    },
}

/// Dedicated v3 §2 Audio Service thread façade.
///
/// `spawn` detaches the single `RtProcessor` before moving `EngineService` to its
/// control thread. Call `shutdown` only after the backend stream owning that processor
/// has been dropped, preserving the v3.2 §2 retire sequence.
pub struct EngineServiceThread {
    requests: mpsc::Sender<ServiceRequest>,
    join: std::sync::Mutex<Option<JoinHandle<()>>>,
    shutdown_failed: AtomicBool,
    transport: TransportControl,
    output_tap: crate::OutputTap,
    export_active: Arc<AtomicBool>,
}

/// Holds the Service-thread edit gate until released or dropped.
///
/// The gate is serialized with project mutation requests. Requests already ahead of the freeze
/// complete before acquisition returns; later edits are rejected until this guard is released.
/// Manual Save remains available so a handoff can persist the final settled snapshot.
pub struct ProjectEditGate {
    requests: mpsc::Sender<ServiceRequest>,
    active: bool,
}

impl ProjectEditGate {
    /// Seals all project writes after the final manual save and before releasing the session.
    ///
    /// The Service thread serializes this transition with save/capture work. If a capture is
    /// still pending, sealing fails so the caller can keep the session and retry safely.
    pub fn seal_for_handoff(&self) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SealProjectForHandoff { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??;
        Ok(())
    }

    /// Re-enables project editing and waits until the Service thread accepts the transition.
    pub fn release(mut self) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SetProjectEditsFrozen {
                frozen: false,
                response: Some(response),
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??;
        self.active = false;
        Ok(())
    }

    /// Leaves the Service thread frozen when the owning process is exiting.
    pub fn keep_frozen(mut self) {
        self.active = false;
    }
}

impl Drop for ProjectEditGate {
    fn drop(&mut self) {
        if self.active {
            let _ = self.requests.send(ServiceRequest::SetProjectEditsFrozen {
                frozen: false,
                response: None,
            });
        }
    }
}

impl EngineServiceThread {
    /// Starts a dedicated Service thread and returns its detached RT processor.
    pub fn spawn(
        mut service: EngineService,
    ) -> Result<(Self, RtProcessor), EngineServiceThreadError> {
        let rt = service
            .take_rt_processor()
            .ok_or(EngineServiceThreadError::RtAlreadyDetached)?;
        let transport = service.transport();
        let output_tap = service.output_tap();
        let export_active = Arc::clone(&service.export_active);
        let (requests, receiver) = mpsc::channel();
        let (offline_render_requests, offline_render_receiver) = mpsc::sync_channel(1);
        let offline_render_join = thread::Builder::new()
            .name("float-offline-render".to_owned())
            .spawn(move || offline_render_worker(offline_render_receiver))
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        let capture_worker = crate::plugin_capture::PluginCaptureWorker::spawn()
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        let join = thread::Builder::new()
            .name("float-audio-service".to_owned())
            .spawn(move || {
                service_thread_loop(
                    service,
                    receiver,
                    offline_render_requests,
                    offline_render_join,
                    capture_worker,
                )
            });
        let join = match join {
            Ok(join) => join,
            Err(_) => return Err(EngineServiceThreadError::Disconnected),
        };
        Ok((
            Self {
                requests,
                join: std::sync::Mutex::new(Some(join)),
                shutdown_failed: AtomicBool::new(false),
                transport,
                output_tap,
                export_active,
            },
            rt,
        ))
    }

    /// Returns runtime-only transport control shared with RT.
    pub fn transport(&self) -> TransportControl {
        self.transport.clone()
    }

    /// Freezes project mutations at the serialized Service boundary.
    ///
    /// Use after native editor gestures have been flushed. Dropping or explicitly releasing the
    /// returned guard re-enables editing.
    pub fn freeze_project_edits(&self) -> Result<ProjectEditGate, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SetProjectEditsFrozen {
                frozen: true,
                response: Some(response),
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??;
        Ok(ProjectEditGate {
            requests: self.requests.clone(),
            active: true,
        })
    }

    /// Returns the master output tap handle shared with the RT processor.
    pub fn output_tap(&self) -> crate::OutputTap {
        self.output_tap.clone()
    }

    /// Whether a streaming audio export is pending or rendering.
    pub fn export_active(&self) -> bool {
        self.export_active.load(Ordering::Acquire)
    }

    /// Returns a structurally shared project/history snapshot from the Service thread.
    pub fn snapshot(&self) -> Result<EngineSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Snapshot { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Test-only one-shot notification of the next successful offline render admission.
    #[cfg(feature = "test-offline-render-admission")]
    pub fn observe_next_offline_render_admission(
        &self,
    ) -> Result<mpsc::Receiver<()>, EngineServiceThreadError> {
        let (notification, admitted) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ObserveNextOfflineRenderAdmission { notification })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(admitted)
    }

    /// Captures project/revision/health and immutable render inputs atomically.
    pub fn offline_snapshot(
        &self,
    ) -> Result<(EngineSnapshot, OfflineSnapshotRenderer), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::OfflineSnapshot { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceThreadError::Service)
    }

    /// Returns one atomic project/live-graph plug-in bus layout snapshot.
    pub fn query_plugin_bus_layouts(
        &self,
    ) -> Result<PluginBusLayoutSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPluginBusLayouts { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns only the live plug-in health projection without cloning project history or
    /// dynamic parameter metadata. This is suitable for low-frequency UI health polling.
    pub fn query_plugin_health(
        &self,
    ) -> Result<Vec<PluginHealthSnapshot>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPluginHealth { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Checks whether one plug-in remains committed and returns the matching revision.
    ///
    /// This narrow query avoids cloning all plug-in parameters and polling health when
    /// the UI only needs to validate an editor handle after asynchronous work.
    pub fn query_plugin_instance_revision(
        &self,
        instance: InstanceId,
    ) -> Result<PluginInstanceRevision, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPluginInstanceRevision { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Matches sandboxed plug-in transport blocks to the audio device buffer.
    ///
    /// See [`EngineService::set_plugin_block_frames`].
    pub fn set_plugin_block_frames(
        &self,
        frames: usize,
    ) -> Result<Result<bool, EngineServiceError>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SetPluginBlockFrames { frames, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Starts mixed-down or stemmed audio export on the Service thread.
    pub fn export_audio(
        &self,
        config: ExportConfig,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ExportAudio {
                config,
                progress_callback,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        let inner = result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(inner?)
    }

    /// Starts a strict export on the Service thread and validates its manifest before publication.
    pub fn export_audio_strict(
        &self,
        config: ExportConfig,
        readiness_override_evidence: Option<String>,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ExportAudioStrict {
                config,
                readiness_override_evidence,
                progress_callback,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        let inner = result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(inner?)
    }

    /// Cancels the active export at the next fixed render-block boundary.
    pub fn cancel_export(&self) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::CancelExport { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Sets the directory where durable export manifests are written.
    ///
    /// When unset, manifests are stored under the OS temporary directory rather
    /// than beside exported audio files.
    pub fn set_export_manifest_dir(
        &self,
        dir: impl Into<PathBuf>,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SetExportManifestDir {
                dir: dir.into(),
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Phase 3.5: directly records a preference event to an intent's log on the Service thread.
    pub fn record_preference(
        &self,
        intent_id: float_core::CreativeIntentId,
        action: float_core::PreferenceAction,
        timestamp_ms: i64,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RecordPreference {
                intent_id,
                action,
                timestamp_ms,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceThreadError::Service)
    }

    /// Produces a compiled, uncommitted draft on the Service thread.
    pub fn propose_batch(
        &self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<Draft, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Propose {
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Produces a compiled draft only if the project still has the observed revision.
    pub fn propose_batch_at_revision(
        &self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<Draft, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ProposeAtRevision {
                batch,
                expected_revision,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Commits a batch and waits for graph publication on the Service thread.
    pub fn apply_batch(
        &self,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Apply {
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Commits a batch and returns its exact post-commit snapshot before another request runs.
    ///
    /// This keeps callers from associating commit metadata with a later project revision. When
    /// `expected_revision` is present, the usual revision fence is applied.
    pub fn apply_batch_and_snapshot(
        &self,
        batch: Batch,
        expected_revision: Option<ProjectRevision>,
        context: ApplyContext,
    ) -> Result<(CommitResult, EngineSnapshot), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyWithSnapshot {
                batch,
                expected_revision,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Writes a live compiled-graph target without revision, history, draft, or publish work.
    pub fn preview_track_param(
        &self,
        track: TrackId,
        value: TrackParam,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::PreviewTrackParam {
                track,
                value,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Commits only if the Service revision still matches the proposal base revision.
    pub fn apply_batch_at_revision(
        &self,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyAtRevision {
                batch,
                expected_revision,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Imports and registers one WAV on the Service thread.
    pub fn import_wav(
        &self,
        importer: MediaImportService,
        source: impl Into<PathBuf>,
        media_id: MediaId,
        context: ApplyContext,
    ) -> Result<ImportedMedia, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Import {
                importer,
                source: source.into(),
                media_id,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers imported media and commits one prevalidated project batch.
    pub fn apply_imported_media(
        &self,
        imported: ImportedMedia,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyImported {
                imported: Box::new(imported),
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers several imported media and commits one prevalidated batch.
    pub fn apply_imported_media_many(
        &self,
        imported: Vec<ImportedMedia>,
        batch: Batch,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyImportedMany {
                imported,
                batch,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers several imported media and commits them only at the captured revision.
    pub fn apply_imported_media_many_at_revision(
        &self,
        imported: Vec<ImportedMedia>,
        batch: Batch,
        expected_revision: ProjectRevision,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ApplyImportedManyAtRevision {
                imported,
                batch,
                expected_revision,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Registers a peak pyramid for a media asset, if it is still current.
    ///
    /// Returns `Ok(true)` when the peaks were installed and `Ok(false)` when they were rejected
    /// as stale — see [`EngineService::install_peaks`]. Callers must treat `Ok(false)` as a
    /// normal outcome for background work, not an error.
    pub fn register_peaks(
        &self,
        media_id: MediaId,
        peaks: float_media::PeakPyramid,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RegisterPeaks {
                media_id,
                peaks,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Applies one snapshot undo on the Service thread.
    pub fn undo(
        &self,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Undo {
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Applies one snapshot undo on the Service thread if its revision fence still matches.
    pub fn undo_at_revision(
        &self,
        expected: u64,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::UndoAtRevision {
                expected,
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Applies one snapshot redo on the Service thread.
    pub fn redo(
        &self,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Redo {
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Applies one snapshot redo on the Service thread if its revision fence still matches.
    pub fn redo_at_revision(
        &self,
        expected: u64,
        policy: CommandPolicy,
        confirmed: bool,
    ) -> Result<HistoryMoveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RedoAtRevision {
                expected,
                policy,
                confirmed,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Enqueues one validated sample-offset event from the Service thread.
    pub fn send_event(
        &self,
        block_frames: u32,
        event: BlockEvent,
    ) -> Result<(), EngineServiceThreadError> {
        // Observe ingress before queuing: the service may be busy capturing state.
        if !matches!(
            event.event,
            RtEvent::SetParam { .. } | RtEvent::SetPluginParam { .. }
        ) {
            self.transport.note_live_input();
        }
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::SendEvent {
                block_frames,
                event,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceError::from)?;
        Ok(())
    }

    /// Requests an RT-side reset that releases live MIDI notes after an event was rejected.
    pub fn release_live_midi(&self, track: TrackId) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ReleaseLiveMidi { track, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??;
        Ok(())
    }

    /// Saves the current committed snapshot from the Service thread.
    pub fn save_project(
        &self,
        project_dir: impl Into<PathBuf>,
        app_version: impl Into<String>,
    ) -> Result<EngineSaveResult, EngineServiceThreadError> {
        self.save_project_with_context(project_dir, app_version, None)
    }

    /// Saves with the authenticated caller's policy and audit metadata for state capture.
    pub fn save_project_with_context(
        &self,
        project_dir: impl Into<PathBuf>,
        app_version: impl Into<String>,
        context: Option<ApplyContext>,
    ) -> Result<EngineSaveResult, EngineServiceThreadError> {
        self.save_project_with_context_at_revision(project_dir, app_version, context, None)
    }

    /// Saves only if the expected project revision still matches before state capture.
    pub fn save_project_with_context_at_revision(
        &self,
        project_dir: impl Into<PathBuf>,
        app_version: impl Into<String>,
        context: Option<ApplyContext>,
        expected_revision: Option<ProjectRevision>,
    ) -> Result<EngineSaveResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Save {
                project_dir: project_dir.into(),
                app_version: app_version.into(),
                context,
                expected_revision,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Writes one rotating autosave generation from the Service thread.
    pub fn autosave_project(
        &self,
        project_dir: impl AsRef<Path>,
        app_version: impl Into<String>,
        sequence: u64,
        max_generations: usize,
    ) -> Result<PathBuf, EngineServiceThreadError> {
        Ok(self
            .autosave_project_status(project_dir, app_version, sequence, max_generations)?
            .path)
    }

    /// Returns this autosave request's capture outcome as well as its path.
    pub fn autosave_project_status(
        &self,
        project_dir: impl AsRef<Path>,
        app_version: impl Into<String>,
        sequence: u64,
        max_generations: usize,
    ) -> Result<EngineAutosaveResult, EngineServiceThreadError> {
        let project_dir = project_dir.as_ref().to_path_buf();
        let base_manifest_hash = float_persist::current_manifest_fingerprint(&project_dir)
            .map_err(EngineServiceError::from)?;
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::Autosave {
                project_dir,
                base_manifest_hash,
                app_version: app_version.into(),
                sequence,
                max_generations,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)?
            .map_err(EngineServiceThreadError::from)
    }

    /// Returns decimated min/max peak bytes for the given media range.
    pub fn query_peaks(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Result<Option<Vec<u8>>, EngineServiceThreadError> {
        Ok(self
            .query_peaks_with_coverage(media_id, channel, start_frame, end_frame, bins)?
            .map(|result| result.data))
    }

    /// Returns peak bytes plus the exact covered source range.
    pub fn query_peaks_with_coverage(
        &self,
        media_id: MediaId,
        channel: u16,
        start_frame: u64,
        end_frame: u64,
        bins: u32,
    ) -> Result<Option<PeakQueryResult>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryPeaks {
                media_id,
                channel,
                start_frame,
                end_frame,
                bins,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns and resets accumulated post-fader track peaks.
    pub fn query_track_meters(
        &self,
    ) -> Result<Vec<(float_core::TrackId, f32, f32)>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryTrackMeters { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns LUFS and true peak computed from the current master output.
    pub fn query_master_meter(
        &self,
    ) -> Result<crate::MasterMeterSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryMasterMeter { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns the fixed-bin FFT spectrum of the latest master samples.
    pub fn query_master_spectrum(
        &self,
    ) -> Result<crate::MasterSpectrumSnapshot, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryMasterSpectrum { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Reads one built-in instance's editor meters without draining mixer readers.
    pub fn query_instance_meters(
        &self,
        instance: InstanceId,
    ) -> Result<Option<crate::InstanceMeterSnapshot>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryInstanceMeters { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Auditions a built-in effect parameter without revision, history, draft, or publish work.
    pub fn preview_effect_parameter(
        &self,
        instance: InstanceId,
        parameter: String,
        value: f64,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::PreviewEffectParameter {
                instance,
                parameter,
                value,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Auditions an active automation target without changing project history.
    pub fn preview_automation_value(
        &self,
        target: AutomationTarget,
        value: f64,
        end: bool,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::PreviewAutomationValue {
                target,
                value,
                end,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Plays one note on a built-in instrument for audition.
    pub fn trigger_instrument_note(
        &self,
        instance: InstanceId,
        note: u8,
        velocity: u8,
    ) -> Result<bool, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::TriggerInstrumentNote {
                instance,
                note,
                velocity,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Drains peak gain reduction for built-in compressor, limiter, and gate instances.
    pub fn query_gain_reduction_meters(
        &self,
    ) -> Result<Vec<crate::GainReductionSnapshot>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::QueryGainReductionMeters { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Subscribes to committed revision changes without polling snapshots.
    pub fn subscribe_revision(
        &self,
    ) -> Result<mpsc::Receiver<ProjectRevision>, EngineServiceThreadError> {
        let (subscriber, receiver) = mpsc::channel();
        self.requests
            .send(ServiceRequest::SubscribeRevision { subscriber })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(receiver)
    }

    /// Renders the current state through the shared graph execution path.
    pub fn render_current(
        &self,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RenderCurrent {
                start_sample,
                end_sample,
                started: None,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Renders a caller-built project snapshot through the resident media registry.
    pub fn render_project(
        &self,
        project: Project,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<OfflineRender, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RenderProject {
                project,
                start_sample,
                end_sample,
                master_sum_target: None,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Renders a caller-built project snapshot and optionally selects a routed track output.
    pub fn render_project_target(
        &self,
        project: Project,
        start_sample: u64,
        end_sample: u64,
        master_sum_target: Option<TrackId>,
    ) -> Result<OfflineRender, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RenderProject {
                project,
                start_sample,
                end_sample,
                master_sum_target,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Dry-runs and renders a draft without changing the committed project or RT graph.
    pub fn render_draft(
        &self,
        batch: Batch,
        context: ApplyContext,
        start_sample: u64,
        end_sample: u64,
    ) -> Result<(Draft, OfflineRender), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RenderDraft {
                batch,
                context,
                start_sample,
                end_sample,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Forwards one backend-native timing summary to resident Service metrics.
    pub fn record_callback_timing(
        &self,
        timing: crate::CallbackTimingSummary,
    ) -> Result<(), EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RecordCallbackTiming { timing, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Gets a native view control handle without creating another processor.
    pub fn native_plugin_editor(
        &self,
        instance: InstanceId,
    ) -> Result<Option<crate::NativePluginEditor>, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::NativePluginEditor { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Atomically reads editor state and creates its serialized per-parameter fence.
    pub fn plugin_editor_gesture_context(
        &self,
        instance: InstanceId,
        parameter: String,
        expected_processor: crate::NativePluginEditor,
    ) -> Result<PluginEditorGestureContext, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::PluginEditorGestureContext {
                instance,
                parameter,
                expected_processor,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Validates a gesture fence and commits it atomically on the Service thread.
    pub fn commit_plugin_editor_gesture(
        &self,
        fence: PluginEditorGestureFence,
        value: f64,
        context: ApplyContext,
    ) -> Result<CommitResult, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::CommitPluginEditorGesture {
                fence,
                value,
                context,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Recompiles and republishes the current project without a project edit.
    pub fn reinstantiate_plugins(&self) -> Result<ProjectRevision, EngineServiceThreadError> {
        self.reinstantiate_plugin(None)
    }

    /// Recreates one selected plug-in, or retries only unhealthy ones when omitted.
    pub fn reinstantiate_plugin(
        &self,
        instance: Option<InstanceId>,
    ) -> Result<ProjectRevision, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::ReinstantiatePlugins { instance, response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Resamples the project and updates the compiler/runtime to a new sample rate on the Service thread.
    pub fn update_sample_rate(
        &self,
        sample_rate: u32,
    ) -> Result<ProjectRevision, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::UpdateSampleRate {
                sample_rate,
                response,
            })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        Ok(result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)??)
    }

    /// Asks the Service thread to run deferred collection without blocking for a response.
    pub fn collect_retired(&self) -> Result<(), EngineServiceThreadError> {
        self.requests
            .send(ServiceRequest::Collect)
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Returns the live graph-swap, block, xrun, and callback-timing counters.
    pub fn runtime_metrics(&self) -> Result<RuntimeMetrics, EngineServiceThreadError> {
        let (response, result) = mpsc::sync_channel(1);
        self.requests
            .send(ServiceRequest::RuntimeMetrics { response })
            .map_err(|_| EngineServiceThreadError::Disconnected)?;
        result
            .recv()
            .map_err(|_| EngineServiceThreadError::Disconnected)
    }

    /// Stops the Service thread after the backend stream/RT processor has been dropped.
    pub fn shutdown(self) -> Result<RuntimeMetrics, EngineServiceThreadError> {
        self.shutdown_shared()
    }

    /// Stops the Service thread while other runtime handles still share this owner.
    /// The caller must first stop and drop the audio backend that owns the RT processor.
    pub fn shutdown_shared(&self) -> Result<RuntimeMetrics, EngineServiceThreadError> {
        let mut join_slot = self
            .join
            .lock()
            .map_err(|_| EngineServiceThreadError::Panicked)?;
        let Some(join) = join_slot.take() else {
            return if self.shutdown_failed.load(Ordering::Acquire) {
                Err(EngineServiceThreadError::Disconnected)
            } else {
                Ok(RuntimeMetrics::default())
            };
        };
        let shutdown_result = (|| {
            let (response, result) = mpsc::sync_channel(1);
            let sent = self
                .requests
                .send(ServiceRequest::Shutdown { response })
                .is_ok();
            let metrics = if sent { result.recv().ok() } else { None };
            if join.join().is_err() {
                return Err(EngineServiceThreadError::Panicked);
            }
            Ok(metrics.ok_or(EngineServiceThreadError::Disconnected)??)
        })();
        if shutdown_result.is_err() {
            self.shutdown_failed.store(true, Ordering::Release);
        }
        shutdown_result
    }
}

impl Drop for EngineServiceThread {
    fn drop(&mut self) {
        let Some(join) = self.join.get_mut().ok().and_then(Option::take) else {
            return;
        };
        let (response, result) = mpsc::sync_channel(1);
        if self
            .requests
            .send(ServiceRequest::Shutdown { response })
            .is_ok()
        {
            let _ = result.recv();
        }
        let _ = join.join();
    }
}

const MAX_PENDING_SAVE_RESPONDERS: usize = 8;

enum PendingSaveIntent {
    Export {
        config: ExportConfig,
        strict_override: Option<Option<String>>,
        progress_callback: Box<dyn Fn(ExportProgress) + Send + 'static>,
        response: mpsc::SyncSender<Result<(), EngineServiceError>>,
    },
    Save {
        project_dir: PathBuf,
        app_version: String,
        context: Option<Box<ApplyContext>>,
        expected_revision: Option<ProjectRevision>,
        response: mpsc::SyncSender<Result<EngineSaveResult, EngineServiceError>>,
    },
    Autosave {
        project_dir: PathBuf,
        base_manifest_hash: Option<String>,
        app_version: String,
        sequence: u64,
        max_generations: usize,
        response: mpsc::SyncSender<Result<EngineAutosaveResult, EngineServiceError>>,
    },
}

enum PreparedSaveReply {
    Export(
        mpsc::SyncSender<Result<(), EngineServiceError>>,
        Result<(), EngineServiceError>,
    ),
    Save(
        mpsc::SyncSender<Result<EngineSaveResult, EngineServiceError>>,
        Result<EngineSaveResult, EngineServiceError>,
    ),
    Autosave(
        mpsc::SyncSender<Result<EngineAutosaveResult, EngineServiceError>>,
        Result<EngineAutosaveResult, EngineServiceError>,
    ),
}

// Preserve the real send and observe its actual result, including abandoned receivers.
#[cfg(test)]
struct TestReplyQueue<'a, T> {
    response: mpsc::SyncSender<T>,
    all_queued: &'a mut bool,
}

#[cfg(test)]
impl<T> TestReplyQueue<'_, T> {
    fn send(self, value: T) -> Result<(), mpsc::SendError<T>> {
        let result = self.response.send(value);
        *self.all_queued &= result.is_ok();
        result
    }
}

impl PreparedSaveReply {
    fn send(self, #[cfg(test)] all_queued: &mut bool) {
        match self {
            Self::Export(response, result) => {
                let _ = response.send(result);
            }
            Self::Save(response, result) => {
                #[cfg(test)]
                let response = TestReplyQueue {
                    response,
                    all_queued,
                };
                let _ = response.send(result);
            }
            Self::Autosave(response, result) => {
                #[cfg(test)]
                let response = TestReplyQueue {
                    response,
                    all_queued,
                };
                let _ = response.send(result);
            }
        }
    }
}

impl PendingSaveIntent {
    fn fail(self, error: EngineServiceError) {
        match self {
            Self::Export { response, .. } => {
                let _ = response.send(Err(error));
            }
            Self::Save { response, .. } => {
                let _ = response.send(Err(error));
            }
            Self::Autosave { response, .. } => {
                let _ = response.send(Err(error));
            }
        }
    }

    fn inline(self, service: &mut EngineService) {
        match self {
            Self::Export {
                config,
                strict_override,
                progress_callback,
                response,
            } => {
                let _ = response.send(service.export_audio_with_strict_policy(
                    config,
                    strict_override,
                    progress_callback,
                ));
            }
            Self::Save {
                project_dir,
                app_version,
                context,
                expected_revision,
                response,
            } => {
                let _ = response.send(service.save_project_with_context(
                    project_dir,
                    &app_version,
                    context.map(|context| *context),
                    expected_revision,
                ));
            }
            Self::Autosave {
                project_dir,
                base_manifest_hash,
                app_version,
                sequence,
                max_generations,
                response,
            } => {
                let _ = response.send(service.autosave_project_status_with_base_manifest(
                    &project_dir,
                    &app_version,
                    sequence,
                    max_generations,
                    base_manifest_hash,
                ));
            }
        }
    }

    fn prepare(
        self,
        service: &mut EngineService,
        captured: &crate::graph::ExternalPluginStateCapture,
        skipped: &[InstanceId],
    ) -> PreparedSaveReply {
        #[cfg(test)]
        if let Some(hook) = &service.capture_test_current {
            hook.checkpoint(match &self {
                Self::Export { .. } => "export",
                Self::Save { .. } => "save",
                Self::Autosave { .. } => "autosave",
            });
        }
        match self {
            Self::Export {
                config,
                strict_override,
                progress_callback,
                response,
            } => {
                let result = service.adopt_export_capture(captured).and_then(|()| {
                    service.export_audio_from_captured_snapshot(
                        config,
                        strict_override,
                        progress_callback,
                    )
                });
                PreparedSaveReply::Export(response, result)
            }
            Self::Save {
                project_dir,
                app_version,
                context,
                expected_revision,
                response,
            } => {
                let result = service
                    .check_save_revision(expected_revision)
                    .and_then(|()| {
                        service.persist_captured_live_plugin_states_with_context(
                            &project_dir,
                            captured,
                            context.map(|context| *context),
                            skipped,
                        )
                    })
                    .and_then(|failed| {
                        service.persist_project_snapshot(&project_dir, &app_version, false, failed)
                    });
                PreparedSaveReply::Save(response, result)
            }
            Self::Autosave {
                project_dir,
                base_manifest_hash,
                app_version,
                sequence,
                max_generations,
                response,
            } => {
                let mut autosave_bus = service.bus.clone();
                let result = EngineService::persist_autosave_states(
                    &project_dir,
                    captured,
                    &mut autosave_bus,
                    skipped,
                )
                .and_then(|(failed, _, recovery_ahead_of_manifest)| {
                    float_persist::write_autosave_with_base_manifest(
                        &project_dir,
                        autosave_bus.project(),
                        service.bus.revision(),
                        &app_version,
                        sequence,
                        max_generations,
                        base_manifest_hash,
                    )
                    .map(|path| {
                        service.capture_outcome_sequence =
                            service.capture_outcome_sequence.saturating_add(1);
                        EngineAutosaveResult {
                            path,
                            capture_outcome_sequence: service.capture_outcome_sequence,
                            plugin_state_capture_deferred: false,
                            plugin_state_capture_incomplete: !failed.is_empty(),
                            recovery_ahead_of_manifest,
                        }
                    })
                    .map_err(EngineServiceError::from)
                });
                PreparedSaveReply::Autosave(response, result)
            }
        }
    }
}

struct PendingPluginCapture {
    skipped: Vec<InstanceId>,
    origins: Vec<crate::plugin_capture::SandboxCaptureTarget>,
    intents: Vec<PendingSaveIntent>,
    transport_guard: crate::transport::PluginStateCaptureGuard,
    control_guard: Option<crate::runtime::PluginControlCaptureGuard>,
}

// Admission identity is independent of whether the processor can produce an
// authoritative blob. In particular, an unchanged None-token origin can join
// the same pending incomplete Save; real edits remain monotonically touched.
fn capture_target_identity_is_current(
    service: &EngineService,
    origin: &crate::plugin_capture::SandboxCaptureTarget,
) -> bool {
    !service
        .capture_touched_instances
        .as_ref()
        .is_some_and(|touched| touched.contains(&origin.effect.id()))
        && service
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == origin.effect.id())
            == Some(&origin.effect)
        && service.runtime.matches_sandbox_capture_target(origin)
}

fn capture_target_is_current(
    service: &EngineService,
    origin: &crate::plugin_capture::SandboxCaptureTarget,
) -> bool {
    capture_target_identity_is_current(service, origin)
        && service
            .runtime
            .capture_controls_ready_for(origin.effect.id())
        && origin
            .editor_token
            .is_some_and(|token| origin.chain.editor_capture_token_is_current(token))
}

fn dispatch_plugin_capture(
    service: &mut EngineService,
    worker: &mut crate::plugin_capture::PluginCaptureWorker,
    pending: &mut Option<PendingPluginCapture>,
    intent: PendingSaveIntent,
) {
    let export = matches!(intent, PendingSaveIntent::Export { .. });
    let excluded = if export {
        service.export_clap_instances()
    } else {
        Vec::new()
    };
    let targets = || {
        let mut targets = service
            .runtime
            .sandbox_capture_targets(service.bus.project());
        targets.retain(|target| !excluded.contains(&target.effect.id()));
        targets
    };
    if let Some(current) = pending.as_mut() {
        let same_scope = export
            == matches!(
                current.intents.first(),
                Some(PendingSaveIntent::Export { .. })
            )
            || service.export_clap_instances().is_empty();
        let same_targets = same_scope
            && current.origins.len() == targets().len()
            && current
                .origins
                .iter()
                .all(|origin| capture_target_identity_is_current(service, origin));
        if same_targets && current.intents.len() < MAX_PENDING_SAVE_RESPONDERS {
            current.intents.push(intent);
        } else {
            intent.fail(EngineServiceError::PluginCaptureBusy);
        }
        return;
    }
    let origins = targets();
    if origins.is_empty()
        || service.runtime.transport().is_playing()
        || service.runtime.transport().is_recording()
    {
        intent.inline(service);
        return;
    }
    let Some(transport_guard) = service.runtime.transport().begin_plugin_state_capture() else {
        // Play may win the atomic reservation race. Save then uses its normal deferred path.
        if service.runtime.transport().is_playing() || service.runtime.transport().is_recording() {
            intent.inline(service);
        } else {
            intent.fail(EngineServiceError::PluginCaptureBusy);
        }
        return;
    };
    let Some(control_guard) = service.runtime.begin_plugin_control_capture() else {
        drop(transport_guard);
        intent.fail(EngineServiceError::PluginCaptureBusy);
        return;
    };
    // With the transport and callback gates held, a final RT sandbox block may
    // still be completing. Refresh only ready host-control targets after the
    // child has published its receipt; preserve the token's later rechecks.
    let mut origins = targets();
    for target in &mut origins {
        let controls_ready = service
            .runtime
            .capture_controls_ready_for(target.effect.id());
        if controls_ready {
            let rearmed = service
                .runtime
                .rearm_sandbox_capture_guarded(target.effect.id());
            target.editor_token = if rearmed {
                target.chain.editor_capture_token_after_settlement()
            } else {
                None
            };
            if target.editor_token.is_none()
                && std::env::var_os("FLOAT_SANDBOX_DIAGNOSTICS").is_some()
            {
                let reason = if rearmed {
                    "token_settlement_failed"
                } else {
                    "rearm_failed"
                };
                eprintln!(
                    "plugin_capture instance={:?} reason={reason}",
                    target.effect.id()
                );
            }
        } else if std::env::var_os("FLOAT_SANDBOX_DIAGNOSTICS").is_some() {
            eprintln!(
                "plugin_capture instance={:?} reason=controls_not_ready",
                target.effect.id()
            );
        }
    }
    let skipped: Vec<_> = origins
        .iter()
        .filter(|o| o.editor_token.is_some() && o.chain.pending_clap_lanes_only())
        .map(|o| o.effect.id())
        .collect();
    let job_targets: Vec<_> = origins
        .iter()
        .filter(|o| !skipped.contains(&o.effect.id()))
        .cloned()
        .collect();
    let cancelled = worker.cancellation();
    let job: crate::plugin_capture::CaptureJob =
        Box::new(move || crate::plugin_capture::capture_sandbox_targets(&job_targets, &cancelled));
    #[cfg(test)]
    let job = service.capture_job_override.take().unwrap_or(job);
    #[cfg(test)]
    {
        service.capture_test_current = service.capture_test_next.take();
        worker.set_test_job(service.capture_test_current.clone());
    }
    if worker.start(job).is_err() {
        drop(transport_guard);
        intent.fail(EngineServiceError::PluginCaptureWorkerUnavailable);
        return;
    }
    service.capture_touched_instances = Some(std::collections::HashSet::new());
    *pending = Some(PendingPluginCapture {
        skipped,
        origins,
        intents: vec![intent],
        transport_guard,
        control_guard: Some(control_guard),
    });
}

fn finish_plugin_capture(
    service: &mut EngineService,
    pending: PendingPluginCapture,
    result: crate::plugin_capture::CaptureResult,
) {
    let mut captured = result.unwrap_or_else(|_| crate::graph::ExternalPluginStateCapture {
        states: Vec::new(),
        failed_instances: pending
            .origins
            .iter()
            .map(|origin| origin.effect.id())
            .collect(),
        no_clap_state: Vec::new(),
        sandbox_boundaries: Vec::new(),
    });
    // An opaque blob may only be adopted by the exact retained processor and
    // unchanged committed effect. Arrangement edits do not invalidate it.
    captured.states.retain(|(instance, _)| {
        let matches = pending
            .origins
            .iter()
            .find(|origin| origin.effect.id() == *instance)
            .is_some_and(|origin| capture_target_is_current(service, origin));
        if !matches {
            captured.failed_instances.push(*instance);
        }
        matches
    });
    // CLAP affinity stays on the Service thread and uses the current graph,
    // after all sandbox waits have finished. It never crosses to the worker.
    let hosted = service
        .runtime
        .capture_hosted_plugin_states(service.bus.project(), pending.control_guard.as_ref());
    captured.states.extend(hosted.states);
    let excluded = if matches!(
        pending.intents.first(),
        Some(PendingSaveIntent::Export { .. })
    ) {
        service.export_clap_instances()
    } else {
        Vec::new()
    };
    captured.failed_instances.extend(
        hosted
            .failed_instances
            .into_iter()
            .filter(|id| !excluded.contains(id)),
    );
    captured.failed_instances.retain(|instance| {
        service
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .any(|effect| {
                effect.id() == *instance && effect.plugin_id().backend != PluginBackendKind::BuiltIn
            })
    });
    let skipped: Vec<_> = pending
        .origins
        .iter()
        .filter(|o| {
            let id = o.effect.id();
            ((pending.skipped.contains(&id) && o.chain.pending_clap_lanes_only())
                || (captured.no_clap_state.contains(&id)
                    && o.effect.state_ref().is_none()
                    && o.chain.poll_health() == float_plugin_sandbox::PluginHealth::Available))
                && capture_target_is_current(service, o)
        })
        .map(|o| o.effect.id())
        .collect();
    service.capture_touched_instances = None;
    let replies = pending
        .intents
        .into_iter()
        .map(|intent| intent.prepare(service, &captured, &skipped))
        .collect::<Vec<_>>();
    // A completed Save must already permit Play; do not release the guard after
    // sending a reply, which could briefly reject a user's immediate next action.
    #[cfg(test)]
    if let Some(hook) = &service.capture_test_current {
        hook.checkpoint("guard");
    }
    drop(pending.control_guard);
    drop(pending.transport_guard);
    #[cfg(test)]
    if let Some(hook) = &service.capture_test_current {
        hook.checkpoint("responses");
    }
    #[cfg(test)]
    let mut all_queued = true;
    for reply in replies {
        reply.send(
            #[cfg(test)]
            &mut all_queued,
        );
    }
    #[cfg(test)]
    if all_queued && let Some(hook) = &service.capture_test_current {
        hook.complete();
    }
}

fn service_thread_loop(
    mut service: EngineService,
    requests: mpsc::Receiver<ServiceRequest>,
    offline_render_requests: mpsc::SyncSender<OfflineRenderJob>,
    offline_render_join: JoinHandle<()>,
    mut capture_worker: crate::plugin_capture::PluginCaptureWorker,
) {
    let mut shutdown_response = None;
    let mut pending_capture = None;
    let mut project_edits_frozen = false;
    let mut project_writes_sealed = false;
    #[cfg(feature = "test-offline-render-admission")]
    let mut offline_admission = None;
    let mut latency_checked = Instant::now();
    loop {
        if let Some(result) = capture_worker.poll()
            && let Some(pending) = pending_capture.take()
        {
            finish_plugin_capture(&mut service, pending, result);
        }
        // Music re-plans a moved plug-in latency at a publication boundary, at
        // most twice a second, and never during a capture or handoff freeze.
        if !project_edits_frozen
            && pending_capture.is_none()
            && latency_checked.elapsed() >= Duration::from_millis(500)
        {
            latency_checked = Instant::now();
            let _ = service.replan_music_latency_if_needed();
        }
        let request = match requests.recv_timeout(Duration::from_millis(100)) {
            Ok(request) => request,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                service.collect_retired();
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        };
        match request {
            #[cfg(test)]
            ServiceRequest::CaptureCompletionFence { job, response } => {
                if service
                    .capture_test_current
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &job))
                {
                    job.register(response);
                } else {
                    let _ = response.send(false);
                }
            }
            ServiceRequest::SetProjectEditsFrozen { frozen, response } => {
                let result = if frozen && project_edits_frozen {
                    Err(EngineServiceError::ProjectEditGateAlreadyHeld)
                } else if frozen
                    && (pending_capture.is_some() || !service.transport().begin_handoff_freeze())
                {
                    Err(EngineServiceError::ProjectEditGateBusy)
                } else {
                    if !frozen {
                        service.transport().end_handoff_freeze();
                        project_writes_sealed = false;
                    }
                    project_edits_frozen = frozen;
                    Ok(())
                };
                if let Some(response) = response {
                    let _ = response.send(result);
                }
            }
            ServiceRequest::SealProjectForHandoff { response } => {
                let result = if !project_edits_frozen || pending_capture.is_some() {
                    Err(EngineServiceError::ProjectEditGateBusy)
                } else {
                    project_writes_sealed = true;
                    Ok(())
                };
                let _ = response.send(result);
            }
            ServiceRequest::Snapshot { response } => {
                let _ = response.send(service.snapshot());
            }
            #[cfg(feature = "test-offline-render-admission")]
            ServiceRequest::ObserveNextOfflineRenderAdmission { notification } => {
                offline_admission = Some(notification);
            }
            ServiceRequest::OfflineSnapshot { response } => {
                if service.bulk_analysis_active.swap(true, Ordering::AcqRel) {
                    let _ = response.send(Err(EngineServiceError::OfflineRenderBusy));
                    continue;
                }
                let renderer = OfflineSnapshotRenderer {
                    compiler: service.compiler.clone(),
                    media: service.media.clone(),
                    generation: service.next_generation,
                    batch_active: Arc::clone(&service.bulk_analysis_active),
                    preroll_start: 0,
                    cancelled: None,
                };
                #[cfg(feature = "test-offline-render-admission")]
                if let Some(notification) = offline_admission.take() {
                    let _ = notification.try_send(());
                }
                let _ = response.send(Ok((service.snapshot(), renderer)));
            }
            ServiceRequest::QueryPluginBusLayouts { response } => {
                let _ = response.send(service.plugin_bus_layout_snapshot());
            }
            ServiceRequest::QueryPluginHealth { response } => {
                let _ = response.send(service.runtime.plugin_health());
            }
            ServiceRequest::QueryPluginInstanceRevision { instance, response } => {
                let _ = response.send(service.plugin_instance_revision(instance));
            }
            ServiceRequest::SetPluginBlockFrames { frames, response } => {
                let _ = response.send(service.set_plugin_block_frames(frames));
            }
            ServiceRequest::Propose {
                batch,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.propose_batch(batch, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::ProposeAtRevision {
                batch,
                expected_revision,
                context,
                response,
            } => {
                let current = service.revision();
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else if current != expected_revision {
                    Err(crate::EngineServiceError::from(
                        float_core::CommandError::StaleDraft {
                            base: expected_revision.get(),
                            current: current.get(),
                        },
                    ))
                } else {
                    service.propose_batch(batch, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::Apply {
                batch,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.apply_batch(batch, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::ApplyWithSnapshot {
                batch,
                expected_revision,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    let committed = match expected_revision {
                        Some(expected_revision) => {
                            service.apply_batch_at_revision(batch, expected_revision, context)
                        }
                        None => service.apply_batch(batch, context),
                    };
                    committed.map(|committed| (committed, service.snapshot()))
                };
                let _ = response.send(result);
            }
            ServiceRequest::PreviewTrackParam {
                track,
                value,
                response,
            } => {
                let _ = response
                    .send(!project_edits_frozen && service.preview_track_param(track, &value));
            }
            ServiceRequest::PreviewEffectParameter {
                instance,
                parameter,
                value,
                response,
            } => {
                let _ = response.send(
                    !project_edits_frozen
                        && service.preview_effect_parameter(instance, &parameter, value),
                );
            }
            ServiceRequest::PreviewAutomationValue {
                target,
                value,
                end,
                response,
            } => {
                let result = if project_edits_frozen && !end {
                    false
                } else {
                    service
                        .preview_automation_value(target, value, end)
                        .unwrap_or(false)
                };
                let _ = response.send(result);
            }
            ServiceRequest::TriggerInstrumentNote {
                instance,
                note,
                velocity,
                response,
            } => {
                let _ = response.send(
                    !project_edits_frozen
                        && service.trigger_instrument_note(instance, note, velocity),
                );
            }
            ServiceRequest::QueryInstanceMeters { instance, response } => {
                let _ = response.send(service.instance_meters(instance));
            }
            ServiceRequest::ApplyAtRevision {
                batch,
                expected_revision,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.apply_batch_at_revision(batch, expected_revision, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::Import {
                importer,
                source,
                media_id,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.import_wav(&importer, source, media_id, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::ApplyImported {
                imported,
                batch,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.apply_imported_media(*imported, batch, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::ApplyImportedMany {
                imported,
                batch,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.apply_imported_media_many(imported, batch, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::ApplyImportedManyAtRevision {
                imported,
                batch,
                expected_revision,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.apply_imported_media_many_at_revision(
                        imported,
                        batch,
                        expected_revision,
                        context,
                    )
                };
                let _ = response.send(result);
            }
            ServiceRequest::RegisterPeaks {
                media_id,
                peaks,
                response,
            } => {
                let installed = service.install_peaks(media_id, peaks);
                let _ = response.send(installed);
            }
            ServiceRequest::Undo {
                policy,
                confirmed,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.undo(&policy, confirmed)
                };
                let _ = response.send(result);
            }
            ServiceRequest::UndoAtRevision {
                expected,
                policy,
                confirmed,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.undo_at_revision(expected, &policy, confirmed)
                };
                let _ = response.send(result);
            }
            ServiceRequest::Redo {
                policy,
                confirmed,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.redo(&policy, confirmed)
                };
                let _ = response.send(result);
            }
            ServiceRequest::RedoAtRevision {
                expected,
                policy,
                confirmed,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.redo_at_revision(expected, &policy, confirmed)
                };
                let _ = response.send(result);
            }
            ServiceRequest::SendEvent {
                block_frames,
                event,
                response,
            } => {
                let result = service.event_sender().send(block_frames, event);
                if result.is_ok()
                    && let RtEvent::SetPluginParam { instance, .. }
                    | RtEvent::InstrumentNote { instance, .. } = event.event
                    && let Some(touched) = &mut service.capture_touched_instances
                {
                    touched.insert(instance);
                }
                let _ = response.send(result);
            }
            ServiceRequest::ReleaseLiveMidi { track, response } => {
                let queued = service.runtime.request_live_midi_reset(track);
                let result = queued
                    .then_some(())
                    .ok_or(EngineServiceError::LiveMidiResetTargetMissing(track));
                let _ = response.send(result);
            }
            ServiceRequest::Save {
                project_dir,
                app_version,
                context,
                expected_revision,
                response,
            } => {
                if project_writes_sealed {
                    let _ = response.send(Err(EngineServiceError::ProjectWritesSealed));
                } else if let Err(error) = service.check_save_revision(expected_revision) {
                    let _ = response.send(Err(error));
                } else {
                    dispatch_plugin_capture(
                        &mut service,
                        &mut capture_worker,
                        &mut pending_capture,
                        PendingSaveIntent::Save {
                            project_dir,
                            app_version,
                            context: context.map(Box::new),
                            expected_revision,
                            response,
                        },
                    );
                }
            }
            ServiceRequest::Autosave {
                project_dir,
                base_manifest_hash,
                app_version,
                sequence,
                max_generations,
                response,
            } => {
                if project_writes_sealed {
                    let _ = response.send(Err(EngineServiceError::ProjectWritesSealed));
                } else if project_edits_frozen {
                    let _ = response.send(Err(EngineServiceError::ProjectEditsFrozen));
                } else {
                    dispatch_plugin_capture(
                        &mut service,
                        &mut capture_worker,
                        &mut pending_capture,
                        PendingSaveIntent::Autosave {
                            project_dir,
                            base_manifest_hash,
                            app_version,
                            sequence,
                            max_generations,
                            response,
                        },
                    );
                }
            }
            ServiceRequest::QueryPeaks {
                media_id,
                channel,
                start_frame,
                end_frame,
                bins,
                response,
            } => {
                let _ = response.send(service.query_peaks_with_coverage(
                    media_id,
                    channel,
                    start_frame,
                    end_frame,
                    bins,
                ));
            }
            ServiceRequest::QueryTrackMeters { response } => {
                let _ = response.send(service.runtime.take_track_meters());
            }
            ServiceRequest::QueryMasterMeter { response } => {
                let _ = response.send(service.master_meter());
            }
            ServiceRequest::QueryMasterSpectrum { response } => {
                let _ = response.send(service.master_spectrum());
            }
            ServiceRequest::QueryGainReductionMeters { response } => {
                let _ = response.send(service.take_gain_reduction_meters());
            }
            ServiceRequest::SubscribeRevision { subscriber } => {
                service.revision_subscribers.push(subscriber);
            }
            ServiceRequest::RenderCurrent {
                start_sample,
                end_sample,
                started,
                response,
            } => {
                enqueue_offline_render(
                    &service,
                    &offline_render_requests,
                    service.project().clone(),
                    start_sample,
                    end_sample,
                    None,
                    started,
                    OfflineRenderResponse::Render(response),
                );
            }
            ServiceRequest::RenderProject {
                project,
                start_sample,
                end_sample,
                master_sum_target,
                response,
            } => {
                enqueue_offline_render(
                    &service,
                    &offline_render_requests,
                    project,
                    start_sample,
                    end_sample,
                    master_sum_target,
                    None,
                    OfflineRenderResponse::Render(response),
                );
            }
            ServiceRequest::RenderDraft {
                batch,
                context,
                start_sample,
                end_sample,
                response,
            } => match service.propose_batch(batch, context) {
                Ok(draft) => enqueue_offline_render(
                    &service,
                    &offline_render_requests,
                    draft.project().clone(),
                    start_sample,
                    end_sample,
                    None,
                    None,
                    OfflineRenderResponse::Draft(response, draft),
                ),
                Err(error) => {
                    let _ = response.send(Err(error));
                }
            },
            ServiceRequest::RecordCallbackTiming { timing, response } => {
                service.record_callback_timing(timing);
                let _ = response.send(());
            }
            ServiceRequest::NativePluginEditor { instance, response } => {
                let _ = response.send(service.runtime.native_plugin_editor(instance));
            }
            ServiceRequest::PluginEditorGestureContext {
                instance,
                parameter,
                expected_processor,
                response,
            } => {
                let _ = response.send(service.plugin_editor_gesture_context(
                    instance,
                    parameter,
                    &expected_processor,
                ));
            }
            ServiceRequest::CommitPluginEditorGesture {
                fence,
                value,
                context,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.commit_plugin_editor_gesture(fence, value, context)
                };
                let _ = response.send(result);
            }
            ServiceRequest::ReinstantiatePlugins { instance, response } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.reinstantiate_plugin(instance)
                };
                let _ = response.send(result);
            }
            ServiceRequest::UpdateSampleRate {
                sample_rate,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.update_sample_rate(sample_rate)
                };
                let _ = response.send(result);
            }
            ServiceRequest::Collect => service.collect_retired(),
            ServiceRequest::RuntimeMetrics { response } => {
                let _ = response.send(service.runtime_metrics());
            }
            ServiceRequest::RecordPreference {
                intent_id,
                action,
                timestamp_ms,
                response,
            } => {
                let result = if project_edits_frozen {
                    Err(EngineServiceError::ProjectEditsFrozen)
                } else {
                    service.record_preference(intent_id, action, timestamp_ms);
                    Ok(())
                };
                let _ = response.send(result);
            }
            ServiceRequest::Shutdown { response } => {
                shutdown_response = Some(response);
                break;
            }
            ServiceRequest::ExportAudio {
                config,
                progress_callback,
                response,
            } => {
                if project_edits_frozen {
                    let _ = response.send(Err(EngineServiceError::ProjectEditGateBusy));
                } else {
                    service.transport().stop();
                    dispatch_plugin_capture(
                        &mut service,
                        &mut capture_worker,
                        &mut pending_capture,
                        PendingSaveIntent::Export {
                            config,
                            strict_override: None,
                            progress_callback,
                            response,
                        },
                    );
                }
            }
            ServiceRequest::ExportAudioStrict {
                config,
                readiness_override_evidence,
                progress_callback,
                response,
            } => {
                if project_edits_frozen {
                    let _ = response.send(Err(EngineServiceError::ProjectEditGateBusy));
                } else {
                    service.transport().stop();
                    dispatch_plugin_capture(
                        &mut service,
                        &mut capture_worker,
                        &mut pending_capture,
                        PendingSaveIntent::Export {
                            config,
                            strict_override: Some(readiness_override_evidence),
                            progress_callback,
                            response,
                        },
                    );
                }
            }
            ServiceRequest::CancelExport { response } => {
                let _ = response.send(service.cancel_export());
            }
            ServiceRequest::SetExportManifestDir { dir, response } => {
                service.set_export_manifest_dir(dir);
                let _ = response.send(());
            }
        }
        // A graph published by the request may still be held by an in-flight RT
        // callback. Collect again after the request and on the next timer tick so
        // retired sandbox children are closed as soon as the callback releases it.
        if let Some(pending) = &pending_capture {
            let changed = pending
                .origins
                .iter()
                .filter(|origin| !capture_target_identity_is_current(&service, origin))
                .map(|origin| origin.effect.id())
                .collect::<Vec<_>>();
            if let Some(touched) = &mut service.capture_touched_instances {
                touched.extend(changed);
            }
        }
        service.collect_retired();
    }
    let capture_joined = capture_worker.shutdown();
    // An accepted capture may have completed as Shutdown arrived. Preserve its
    // durable save outcome instead of discarding a ready result during teardown.
    if let Some(result) = capture_worker.poll()
        && let Some(pending) = pending_capture.take()
    {
        finish_plugin_capture(&mut service, pending, result);
    }
    if let Some(pending) = pending_capture {
        service.capture_touched_instances = None;
        #[cfg(test)]
        if let Some(hook) = &service.capture_test_current {
            hook.checkpoint("guard");
        }
        drop(pending.transport_guard);
        #[cfg(test)]
        if let Some(hook) = &service.capture_test_current {
            hook.checkpoint("responses");
        }
        for intent in pending.intents {
            intent.fail(EngineServiceError::PluginCaptureWorkerUnavailable);
        }
    }
    drop(offline_render_requests);
    let worker_joined = offline_render_join.join().is_ok();
    let shutdown_result = service.shutdown();
    let shutdown_result = if !capture_joined {
        Err(EngineServiceError::PluginCaptureWorkerUnavailable)
    } else if worker_joined {
        shutdown_result
    } else {
        Err(EngineServiceError::OfflineRenderWorkerUnavailable)
    };
    if let Some(response) = shutdown_response {
        let _ = response.send(shutdown_result);
    }
}

#[cfg(test)]
#[path = "capture_test_watchdog.rs"]
pub(crate) mod capture_test_watchdog;

#[cfg(test)]
mod async_plugin_capture_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn native_editor_history_guard_rejects_any_unsettled_target() {
        assert!(!has_unsettled_editor_gesture([false, false]));
        assert!(has_unsettled_editor_gesture([false, true, false]));
    }

    #[test]
    fn editor_epochs_allow_xy_and_unrelated_instance_edits_but_reject_aba_and_preset_replay() {
        let one = InstanceId::from_uuid(uuid::Uuid::from_u128(0xac02));
        let two = InstanceId::from_uuid(uuid::Uuid::from_u128(0xac03));
        let mut epochs = PluginEditorEpochs::default();
        let x = epochs.parameter(one, "vst3:0");
        let y = epochs.parameter(one, "vst3:2");
        let other = epochs.parameter(two, "vst3:0");
        let preset = epochs.preset(one);
        let processor = crate::NativePluginEditor {
            chain: Arc::new(float_plugin_sandbox::SandboxGainChain::local_fallback(0)),
            capture_runtime: None,
            capture_graph: None,
            timeline_ledger: None,
            live_notes: Arc::from([]),
        };
        let fence = PluginEditorGestureFence {
            instance: one,
            plugin_id: float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "fixture".into(),
            },
            parameter: "vst3:0".into(),
            parameter_epoch: x,
            preset_epoch: preset,
            processor: processor.clone(),
        };
        assert!(plugin_editor_fence_matches(
            &fence,
            &epochs,
            Some(&processor)
        ));

        epochs.advance_commands(&[
            Command::SetEffectParam(float_core::SetEffectParam {
                instance: one,
                param_id: "vst3:2".into(),
                value: 0.75,
            }),
            Command::RenameTrack(float_core::RenameTrack {
                track: TrackId::from_uuid(uuid::Uuid::from_u128(0xac01)),
                name: "Renamed".into(),
            }),
        ]);
        assert_eq!(epochs.parameter(one, "vst3:0"), x);
        assert_ne!(epochs.parameter(one, "vst3:2"), y);
        assert_eq!(epochs.parameter(two, "vst3:0"), other);
        assert_eq!(epochs.preset(one), preset);
        assert!(plugin_editor_fence_matches(
            &fence,
            &epochs,
            Some(&processor)
        ));

        // A→B→A still advances twice, even though the final numeric value can match.
        for value in [0.5, 0.25] {
            epochs.advance_commands(&[Command::SetEffectParam(float_core::SetEffectParam {
                instance: one,
                param_id: "vst3:0".into(),
                value,
            })]);
        }
        assert_ne!(epochs.parameter(one, "vst3:0"), x);
        assert!(!plugin_editor_fence_matches(
            &fence,
            &epochs,
            Some(&processor)
        ));

        let preset_fence = PluginEditorGestureFence {
            instance: one,
            plugin_id: float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "fixture".into(),
            },
            parameter: "vst3:0".into(),
            parameter_epoch: epochs.parameter(one, "vst3:0"),
            preset_epoch: preset,
            processor: processor.clone(),
        };
        epochs.advance_commands(&[Command::LoadPluginPreset(float_core::LoadPluginPreset {
            instance: one,
            preset_ref: "fixture".into(),
            clear_parameter_overrides: false,
        })]);
        // Undo/redo carries the same forward preset command and remains fenced.
        epochs.advance_commands(&[Command::LoadPluginPreset(float_core::LoadPluginPreset {
            instance: one,
            preset_ref: "fixture".into(),
            clear_parameter_overrides: false,
        })]);
        assert_ne!(epochs.preset(one), preset);
        assert!(!plugin_editor_fence_matches(
            &preset_fence,
            &epochs,
            Some(&processor)
        ));
    }

    #[test]
    fn editor_fence_rejects_replaced_processor_even_when_epochs_match() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xac02));
        let original = crate::NativePluginEditor {
            chain: Arc::new(float_plugin_sandbox::SandboxGainChain::local_fallback(0)),
            capture_runtime: None,
            capture_graph: None,
            timeline_ledger: None,
            live_notes: Arc::from([]),
        };
        let replacement = crate::NativePluginEditor {
            chain: Arc::new(float_plugin_sandbox::SandboxGainChain::local_fallback(0)),
            capture_runtime: None,
            capture_graph: None,
            timeline_ledger: None,
            live_notes: Arc::from([]),
        };
        let epochs = PluginEditorEpochs::default();
        let fence = PluginEditorGestureFence {
            instance,
            plugin_id: float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "fixture".into(),
            },
            parameter: "vst3:3".into(),
            parameter_epoch: 0,
            preset_epoch: 0,
            processor: original.clone(),
        };

        assert!(plugin_editor_fence_matches(
            &fence,
            &epochs,
            Some(&original)
        ));
        assert!(!plugin_editor_fence_matches(
            &fence,
            &epochs,
            Some(&replacement)
        ));
    }

    #[test]
    fn same_target_epoch_ignores_global_revision_but_rejects_target_aba_and_replacement() {
        let instance = InstanceId::from_uuid(uuid::Uuid::from_u128(0xac02));
        let processor = crate::NativePluginEditor {
            chain: Arc::new(float_plugin_sandbox::SandboxGainChain::local_fallback(0)),
            capture_runtime: None,
            capture_graph: None,
            timeline_ledger: None,
            live_notes: Arc::from([]),
        };
        let fence = PluginEditorGestureFence {
            instance,
            plugin_id: float_core::PluginId {
                backend: PluginBackendKind::Vst3,
                id: "fixture".into(),
            },
            parameter: "vst3:3".into(),
            parameter_epoch: 4,
            preset_epoch: 2,
            processor: processor.clone(),
        };
        let same_target = fence.clone();
        assert!(fence.same_target_epoch(&same_target));

        let mut unrelated_parameter = fence.clone();
        unrelated_parameter.parameter = "vst3:4".into();
        assert!(!fence.same_target_epoch(&unrelated_parameter));
        let mut after_aba = fence.clone();
        after_aba.parameter_epoch += 2;
        assert!(!fence.same_target_epoch(&after_aba));
        let mut after_preset = fence.clone();
        after_preset.preset_epoch += 1;
        assert!(!fence.same_target_epoch(&after_preset));
        let mut replaced_processor = fence.clone();
        replaced_processor.processor = crate::NativePluginEditor {
            chain: Arc::new(float_plugin_sandbox::SandboxGainChain::local_fallback(0)),
            capture_runtime: None,
            capture_graph: None,
            timeline_ledger: None,
            live_notes: Arc::from([]),
        };
        assert!(!fence.same_target_epoch(&replaced_processor));
    }

    #[test]
    fn explicit_preset_undo_and_redo_advance_the_gesture_fence() {
        let (mut service, _, instances) = fixture();
        let instance = instances[0];
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        let mut previous = service.plugin_editor_epochs.preset(instance);
        service
            .apply_batch(
                Batch::new(
                    "Load preset",
                    vec![Command::LoadPluginPreset(float_core::LoadPluginPreset {
                        instance,
                        preset_ref: "fixture-preset-state".into(),
                        clear_parameter_overrides: false,
                    })],
                ),
                service_user_context(10, policy.clone()),
            )
            .unwrap();
        assert!(service.plugin_editor_epochs.preset(instance) > previous);

        previous = service.plugin_editor_epochs.preset(instance);
        service.undo(&policy, true).unwrap();
        assert!(service.plugin_editor_epochs.preset(instance) > previous);

        previous = service.plugin_editor_epochs.preset(instance);
        service.redo(&policy, true).unwrap();
        assert!(service.plugin_editor_epochs.preset(instance) > previous);
        service.shutdown().unwrap();
    }

    #[test]
    fn autosave_reply_preserves_failed_capture_without_becoming_manual_save() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let before = service.snapshot().revision();
        let mut all_queued = true;
        let (response, result) = mpsc::sync_channel(1);
        PendingSaveIntent::Autosave {
            project_dir: dir.path().to_owned(),
            base_manifest_hash: None,
            app_version: "capture-test".into(),
            sequence: 1,
            max_generations: 2,
            response,
        }
        .prepare(
            &mut service,
            &crate::graph::ExternalPluginStateCapture {
                states: Vec::new(),
                failed_instances: vec![instances[0]],
                no_clap_state: Vec::new(),
                sandbox_boundaries: Vec::new(),
            },
            &[],
        )
        .send(&mut all_queued);
        assert!(all_queued);
        let saved = result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(saved.plugin_state_capture_incomplete);
        assert!(!saved.plugin_state_capture_deferred);
        assert!(!saved.recovery_ahead_of_manifest);
        assert!(saved.path.exists());
        assert_eq!(service.snapshot().revision(), before);
        assert!(float_persist::latest_valid_autosave(dir.path()).is_some());
        assert!(!dir.path().join("manifests/current.json").exists());
        service.shutdown().unwrap();
    }

    #[test]
    fn agent_state_capture_preserves_audit_metadata_and_policy_limits() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let actor = Actor::AI {
            session_id: "preset-agent".into(),
        };
        let group = float_core::UndoGroup {
            id: uuid::Uuid::new_v4(),
            label: "Save sound".into(),
        };
        let context = ApplyContext::execute(
            actor.clone(),
            Timestamp::new(123),
            CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 1),
        )
        .with_source(ActionSource::Mcp)
        .with_action_id(ActionId::new("agent.save_plugin_preset"))
        .with_undo_group(Some(group.clone()));
        let captured = crate::graph::ExternalPluginStateCapture {
            states: instances
                .iter()
                .map(|instance| (*instance, b"captured sound".to_vec()))
                .collect(),
            failed_instances: Vec::new(),
            no_clap_state: Vec::new(),
            sandbox_boundaries: Vec::new(),
        };
        let before = service.bus.revision();
        assert!(
            EngineService::persist_captured_plugin_states_to_bus_with_context(
                dir.path(),
                &captured,
                &mut service.bus,
                false,
                Some(context.clone())
            )
            .is_err()
        );
        assert_eq!(service.bus.revision(), before);
        assert!(
            service.bus.project().tracks()[0]
                .chain()
                .iter()
                .all(|effect| effect.state_ref().is_none())
        );
        let captured = crate::graph::ExternalPluginStateCapture {
            states: vec![(instances[0], b"captured sound".to_vec())],
            failed_instances: Vec::new(),
            no_clap_state: Vec::new(),
            sandbox_boundaries: Vec::new(),
        };
        let (_, result, _) = EngineService::persist_captured_plugin_states_to_bus_with_context(
            dir.path(),
            &captured,
            &mut service.bus,
            false,
            Some(context),
        )
        .unwrap();
        let result = result.unwrap();
        assert_eq!(result.audit_entry().actor(), &actor);
        assert_eq!(result.audit_entry().source(), ActionSource::Mcp);
        assert_eq!(
            result.audit_entry().action_id().as_str(),
            "agent.save_plugin_preset"
        );
        assert_eq!(result.audit_entry().undo_group(), Some(&group));
        service.shutdown().unwrap();
    }

    #[test]
    fn autosave_projects_captured_plugin_state_without_mutating_live_history() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 1);
        service
            .apply_batch(
                Batch::new(
                    "seed retained redo history",
                    vec![Command::SetTrackParam(float_core::SetTrackParam {
                        track: service.bus.project().tracks()[0].id(),
                        value: TrackParam::Mute(true),
                    })],
                ),
                ApplyContext::execute(Actor::User, Timestamp::new(1), policy.clone()),
            )
            .unwrap();
        service.undo(&policy, true).unwrap();
        let before_project = service.bus.project().clone();
        let before_revision = service.bus.revision();
        let before_cursor = service.bus.history_cursor();
        let before_history = service.bus.shared_history();
        let captured = crate::graph::ExternalPluginStateCapture {
            states: vec![
                (instances[0], b"captured opaque state one".to_vec()),
                (instances[1], b"captured opaque state two".to_vec()),
            ],
            failed_instances: Vec::new(),
            no_clap_state: Vec::new(),
            sandbox_boundaries: Vec::new(),
        };
        let mut all_queued = true;
        let (response, result) = mpsc::sync_channel(1);
        PendingSaveIntent::Autosave {
            project_dir: dir.path().to_owned(),
            base_manifest_hash: None,
            app_version: "capture-test".into(),
            sequence: 1,
            max_generations: 2,
            response,
        }
        .prepare(&mut service, &captured, &[])
        .send(&mut all_queued);
        assert!(all_queued);

        let saved = result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(!saved.plugin_state_capture_incomplete);
        assert!(saved.recovery_ahead_of_manifest);
        assert_eq!(service.bus.project(), &before_project);
        assert_eq!(service.bus.revision(), before_revision);
        assert_eq!(service.bus.history_cursor(), before_cursor);
        assert!(std::sync::Arc::ptr_eq(
            &service.bus.shared_history(),
            &before_history
        ));

        let autosave = float_persist::latest_valid_autosave(dir.path()).unwrap();
        assert_eq!(autosave.revision, before_revision);
        for (instance, bytes) in &captured.states {
            let effect = autosave
                .loaded
                .project()
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .find(|effect| effect.id() == *instance)
                .unwrap();
            assert_eq!(
                float_persist::load_plugin_state(dir.path(), effect.state_ref().unwrap()).unwrap(),
                *bytes
            );
        }
        assert!(!dir.path().join("manifests/current.json").exists());
        service.shutdown().unwrap();
    }

    #[test]
    fn authoritative_capture_persists_blob_and_reload_does_not_apply_stale_overrides() {
        let (mut service, _, instances) = fixture();
        let rt = calibrate_direct_fixture(&mut service);
        let instance = instances[0];
        let dir = tempfile::tempdir().unwrap();
        let editor = service.runtime.native_plugin_editor(instance).unwrap();
        editor.chain.attach_editor_consumer();
        assert!(
            editor.acknowledge_external_state_change(0),
            "fixture enters the same recovery boundary as an overflowed vendor burst"
        );

        let saved = service.save_project(dir.path(), "capture-test").unwrap();
        assert!(!saved.plugin_state_capture_incomplete);
        let effect = service
            .bus
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
            .unwrap();
        assert!(effect.params().is_empty());
        let expected_hash = effect.state_ref().unwrap().hash.clone();

        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        let reloaded_effect = loaded
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instance)
            .unwrap();
        assert!(reloaded_effect.params().is_empty());
        assert_eq!(reloaded_effect.state_ref().unwrap().hash, expected_hash);

        // Model closing and reopening the project: do not keep both two-tenant runtimes
        // locked in memory at once. A panic while compiling the second graph would also
        // bypass the first runtime's basedrop collector and poison subsequent tests.
        let old_chains = instances
            .iter()
            .map(|id| Arc::downgrade(&service.runtime.native_plugin_editor(*id).unwrap().chain))
            .collect::<Vec<_>>();
        drop(editor);
        drop(rt);
        service.shutdown().unwrap();
        assert!(old_chains.iter().all(|chain| chain.upgrade().is_none()));

        let graph = crate::GraphCompiler::with_project_dir(dir.path())
            .compile(loaded.project(), &PlaybackMedia::new(), 2)
            .unwrap();
        let recaptured = graph.capture_external_plugin_states();
        let bytes = recaptured
            .states
            .iter()
            .find_map(|(id, bytes)| (*id == instance).then_some(bytes))
            .unwrap();
        assert_eq!(blake3::hash(bytes).to_hex().as_str(), expected_hash);
    }

    #[test]
    fn delayed_autosave_keeps_its_origin_manifest_fence_after_same_revision_replacement() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        float_persist::save_project(
            dir.path(),
            service.bus.project(),
            service.bus.revision(),
            "capture-origin",
        )
        .unwrap();
        let origin_hash = float_persist::current_manifest_fingerprint(dir.path())
            .unwrap()
            .unwrap();
        float_persist::save_project(
            dir.path(),
            service.bus.project(),
            service.bus.revision(),
            "later-manual-save",
        )
        .unwrap();
        let replacement_hash = float_persist::current_manifest_fingerprint(dir.path())
            .unwrap()
            .unwrap();
        assert_ne!(origin_hash, replacement_hash);

        let mut all_queued = true;
        let (response, result) = mpsc::sync_channel(1);
        PendingSaveIntent::Autosave {
            project_dir: dir.path().to_owned(),
            base_manifest_hash: Some(origin_hash.clone()),
            app_version: "capture-test".into(),
            sequence: 1,
            max_generations: 2,
            response,
        }
        .prepare(
            &mut service,
            &crate::graph::ExternalPluginStateCapture {
                states: vec![(instances[0], b"captured delayed state".to_vec())],
                failed_instances: Vec::new(),
                no_clap_state: Vec::new(),
                sandbox_boundaries: Vec::new(),
            },
            &[],
        )
        .send(&mut all_queued);
        assert!(all_queued);

        let saved = result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(saved.recovery_ahead_of_manifest);
        let autosave = float_persist::latest_valid_autosave(dir.path()).unwrap();
        assert_eq!(
            autosave.base_manifest_hash.as_deref(),
            Some(origin_hash.as_str())
        );
        assert_ne!(
            autosave.base_manifest_hash.as_deref(),
            Some(replacement_hash.as_str())
        );
        service.shutdown().unwrap();
    }

    #[test]
    fn direct_autosave_keeps_runtime_capture_off_the_live_command_bus() {
        let (mut service, _, instances) = fixture();
        let rt = calibrate_direct_fixture(&mut service);
        let dir = tempfile::tempdir().unwrap();
        let before_project = service.bus.project().clone();
        let before_revision = service.bus.revision();
        let before_cursor = service.bus.history_cursor();
        let before_history = service.bus.shared_history();

        let saved = service
            .autosave_project_status(dir.path(), "capture-test", 1, 2)
            .unwrap();
        assert!(saved.recovery_ahead_of_manifest);

        assert_eq!(service.bus.project(), &before_project);
        assert_eq!(service.bus.revision(), before_revision);
        assert_eq!(service.bus.history_cursor(), before_cursor);
        assert!(std::sync::Arc::ptr_eq(
            &service.bus.shared_history(),
            &before_history
        ));
        let autosave = float_persist::latest_valid_autosave(dir.path()).unwrap();
        assert_eq!(autosave.revision, before_revision);
        if !saved.plugin_state_capture_incomplete {
            for instance in instances {
                assert!(
                    autosave
                        .loaded
                        .project()
                        .tracks()
                        .iter()
                        .flat_map(|track| track.chain())
                        .find(|effect| effect.id() == instance)
                        .and_then(|effect| effect.state_ref())
                        .is_some()
                );
            }
        }
        assert!(!dir.path().join("manifests/current.json").exists());
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    fn capture_keeps_a_committed_state_the_live_child_does_not_reflect_yet() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let chain = Arc::new(float_plugin_sandbox::SandboxGainChain::new_with_options(
            0,
            float_plugin_sandbox::SandboxPrepareOptions::default(),
        ));
        let instance = instances[0];
        let state_of = |service: &EngineService| {
            service
                .bus
                .project()
                .tracks()
                .iter()
                .flat_map(|track| track.chain())
                .find(|effect| effect.id() == instance)
                .and_then(|effect| effect.state_ref())
                .map(|state_ref| state_ref.hash.clone())
        };
        let capture = |chain: &Arc<float_plugin_sandbox::SandboxGainChain>, bytes: &[u8]| {
            crate::graph::ExternalPluginStateCapture {
                states: vec![(instance, bytes.to_vec())],
                failed_instances: Vec::new(),
                no_clap_state: Vec::new(),
                sandbox_boundaries: vec![crate::graph::CapturedSandboxBoundary {
                    instance,
                    chain: Arc::clone(chain),
                    readings: Default::default(),
                    token: chain.editor_capture_token().unwrap(),
                }],
            }
        };

        // A preset load committed a blob the live child has not been rebuilt with.
        chain.set_reflected_state(Some("loaded-preset".into()));
        let (failed, maintenance, _) = EngineService::persist_captured_plugin_states_to_bus(
            dir.path(),
            &capture(&chain, b"stale default state"),
            &mut service.bus,
            false,
        )
        .unwrap();
        assert!(failed.is_empty() || !failed.contains(&instance));
        assert!(maintenance.is_none());
        assert_eq!(state_of(&service), None);

        // The child reflects the committed (default) state: the capture is kept
        // and the child now reflects the stored blob.
        chain.set_reflected_state(None);
        let (_, maintenance, _) = EngineService::persist_captured_plugin_states_to_bus(
            dir.path(),
            &capture(&chain, b"first capture"),
            &mut service.bus,
            false,
        )
        .unwrap();
        assert!(maintenance.is_some());
        let stored = state_of(&service).unwrap();
        assert_eq!(chain.reflected_state(), Some(Some(stored.clone())));

        // Restored from that blob and never edited in its window: a different
        // report (a vendor still applying the preset) does not replace it.
        let (_, maintenance, _) = EngineService::persist_captured_plugin_states_to_bus(
            dir.path(),
            &capture(&chain, b"vendor default while loading"),
            &mut service.bus,
            false,
        )
        .unwrap();
        assert!(maintenance.is_none());
        assert_eq!(state_of(&service), Some(stored));
        service.shutdown().unwrap();
    }

    #[test]
    fn candidate_ledger_failure_keeps_arrangement_autosave_without_untracked_blobs() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let candidate_ledger = dir.path().join(float_persist::RECOVERY_GC_CANDIDATES);
        std::fs::create_dir_all(candidate_ledger.parent().unwrap()).unwrap();
        std::fs::write(&candidate_ledger, b"not valid jsonl\n").unwrap();

        let captured = crate::graph::ExternalPluginStateCapture {
            states: instances
                .iter()
                .map(|instance| (*instance, b"manual capture".to_vec()))
                .collect(),
            failed_instances: Vec::new(),
            no_clap_state: Vec::new(),
            sandbox_boundaries: Vec::new(),
        };
        let (failed, maintenance, recovery_ahead) =
            EngineService::persist_captured_plugin_states_to_bus(
                dir.path(),
                &captured,
                &mut service.bus,
                false,
            )
            .unwrap();
        assert_eq!(failed.len(), instances.len());
        assert!(instances.iter().all(|instance| failed.contains(instance)));
        assert!(maintenance.is_none());
        assert!(!recovery_ahead);
        assert!(!dir.path().join(float_persist::PLUGIN_STATE_DIR).exists());

        let saved = service
            .autosave_project_status(dir.path(), "capture-test", 1, 2)
            .unwrap();

        assert!(saved.plugin_state_capture_incomplete);
        assert!(!saved.recovery_ahead_of_manifest);
        assert!(saved.path.exists());
        assert!(float_persist::latest_valid_autosave(dir.path()).is_some());
        assert!(!dir.path().join(float_persist::PLUGIN_STATE_DIR).exists());
        assert!(!dir.path().join("manifests/current.json").exists());
        service.shutdown().unwrap();
    }

    #[test]
    fn blob_storage_failure_preserves_arrangement_autosave_and_old_plugin_references() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("blobs")).unwrap();
        std::fs::write(
            dir.path().join(float_persist::PLUGIN_STATE_DIR),
            b"blocked directory",
        )
        .unwrap();
        let before = service.snapshot();
        let captured = crate::graph::ExternalPluginStateCapture {
            states: instances
                .iter()
                .map(|id| (*id, b"new vendor state".to_vec()))
                .collect(),
            failed_instances: Vec::new(),
            no_clap_state: Vec::new(),
            sandbox_boundaries: Vec::new(),
        };
        let mut all_queued = true;
        let (response, result) = mpsc::sync_channel(1);
        PendingSaveIntent::Autosave {
            project_dir: dir.path().to_owned(),
            base_manifest_hash: None,
            app_version: "capture-test".into(),
            sequence: 1,
            max_generations: 2,
            response,
        }
        .prepare(&mut service, &captured, &[])
        .send(&mut all_queued);
        assert!(all_queued);
        let saved = result
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        assert!(saved.plugin_state_capture_incomplete);
        assert!(saved.path.exists());
        assert!(float_persist::latest_valid_autosave(dir.path()).is_some());
        assert_eq!(service.snapshot().revision(), before.revision());
        assert_eq!(service.snapshot().project(), before.project());
        assert!(!dir.path().join("manifests/current.json").exists());
        assert_eq!(
            std::fs::read(dir.path().join(float_persist::PLUGIN_STATE_DIR)).unwrap(),
            b"blocked directory"
        );
        service.shutdown().unwrap();
    }

    #[test]
    fn one_blob_storage_failure_keeps_other_capture_results() {
        let (mut service, _, instances) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let blocked = float_persist::store_plugin_state(dir.path(), b"blocked blob").unwrap();
        let blocked_path = dir
            .path()
            .join(float_persist::PLUGIN_STATE_DIR)
            .join(blocked.hash);
        std::fs::remove_file(&blocked_path).unwrap();
        std::fs::create_dir(&blocked_path).unwrap();
        let captured = crate::graph::ExternalPluginStateCapture {
            states: vec![
                (instances[0], b"blocked blob".to_vec()),
                (instances[1], b"valid blob".to_vec()),
            ],
            failed_instances: Vec::new(),
            no_clap_state: Vec::new(),
            sandbox_boundaries: Vec::new(),
        };
        let failed = service
            .persist_captured_live_plugin_states(dir.path(), &captured)
            .unwrap();
        assert!(failed.contains(&instances[0]));
        assert!(!failed.contains(&instances[1]));
        let snapshot = service.snapshot();
        let effects = snapshot.project().tracks()[0].chain();
        assert!(
            effects
                .iter()
                .find(|effect| effect.id() == instances[0])
                .unwrap()
                .state_ref()
                .is_none()
        );
        let good = effects
            .iter()
            .find(|effect| effect.id() == instances[1])
            .unwrap()
            .state_ref()
            .unwrap();
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), good).unwrap(),
            b"valid blob"
        );
        assert!(blocked_path.is_dir());
        service.shutdown().unwrap();
    }

    #[test]
    fn incomplete_same_origin_coalesces_saves_and_autosave_without_callback() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::incomplete_same_origin_coalesces_saves_and_autosave_without_callback",
            false,
        ) {
            return;
        }
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, count, _, _) =
            blocked_fixture_mode(false, Some(Arc::clone(&job)), false);
        let dir = capture_test_watchdog::fixture();
        let first = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();
        let second = save_async(&service, dir.path());
        let (response, autosave) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Autosave {
                project_dir: dir.path().to_path_buf(),
                base_manifest_hash: None,
                app_version: "incomplete-coalesce".into(),
                sequence: 1,
                max_generations: 2,
                response,
            })
            .unwrap();
        let fence = completion_fence(&service, &job);
        let before = snapshot_while_blocked(&service);
        // Always release the actual worker before asserting a possible RED.
        let early_second = second.try_recv();
        let early_autosave = autosave.try_recv();
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        let first = first.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let second = match early_second {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => second.recv_timeout(Duration::from_secs(2)).unwrap(),
            Err(e) => panic!("{e:?}"),
        };
        let autosave = match early_autosave {
            Ok(value) => value,
            Err(mpsc::TryRecvError::Empty) => {
                autosave.recv_timeout(Duration::from_secs(2)).unwrap()
            }
            Err(e) => panic!("{e:?}"),
        };
        drop(rt);
        service.shutdown_shared().unwrap();
        let second = second.expect("unchanged incomplete origin must coalesce, not Busy");
        let autosave = autosave.expect("unchanged incomplete autosave must coalesce, not Busy");
        assert!(first.plugin_state_capture_incomplete);
        assert!(second.plugin_state_capture_incomplete);
        assert!(autosave.plugin_state_capture_incomplete);
        assert_eq!(count.load(Ordering::Acquire), 1);
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        let recovered = float_persist::latest_valid_autosave(dir.path()).unwrap();
        for project in [loaded.project(), recovered.loaded.project()] {
            for (got, expected) in project.tracks()[0]
                .chain()
                .iter()
                .zip(before.project().tracks()[0].chain())
            {
                assert_eq!(got.id(), expected.id());
                assert_eq!(got.params(), expected.params());
                assert_eq!(got.state_ref(), expected.state_ref());
            }
        }
    }

    fn raw_pending_capture_body(overflow: bool, before_capture: bool) {
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, _, _, instances) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let queue = || {
            for _ in 0..if overflow { 20 } else { 1 } {
                service
                    .send_event(
                        128,
                        BlockEvent {
                            sample_offset: 63,
                            event: RtEvent::SetPluginParam {
                                instance: instances[0],
                                parameter: crate::event::RtPluginParameter::Vst3ParamId(0),
                                value: 0.75,
                                write: AutomationWrite::Touch,
                            },
                        },
                    )
                    .unwrap();
            }
        };
        if before_capture {
            queue();
        }
        let save = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();
        if !before_capture {
            queue();
        }
        snapshot_while_blocked(&service);
        let fence = completion_fence(&service, &job);
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        let saved = save.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let snapshot = service.snapshot().unwrap();
        drop(rt);
        service.shutdown_shared().unwrap();
        assert!(saved.plugin_state_capture_incomplete);
        let effects = snapshot.project().tracks()[0].chain();
        assert!(
            effects[0].state_ref().is_none(),
            "A has unapplied raw controls"
        );
        assert!(
            effects[1].state_ref().is_some(),
            "untouched B must not inherit A FIFO/overflow fence"
        );
        assert_eq!(effects[1].params().get("vst3:0"), Some(&0.25));
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        assert_eq!(loaded.project().tracks()[0].chain()[1], effects[1]);
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), effects[1].state_ref().unwrap()).unwrap(),
            b"barrier-captured-state"
        );
    }

    #[test]
    fn raw_pending_fifo_before_capture_preserves_untouched_instance() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::raw_pending_fifo_before_capture_preserves_untouched_instance",
            false,
        ) {
            return;
        }
        raw_pending_capture_body(false, true);
    }
    #[test]
    fn raw_pending_overflow_before_capture_preserves_untouched_instance() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::raw_pending_overflow_before_capture_preserves_untouched_instance",
            false,
        ) {
            return;
        }
        raw_pending_capture_body(true, true);
    }
    #[test]
    fn raw_pending_fifo_during_capture_preserves_untouched_instance() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::raw_pending_fifo_during_capture_preserves_untouched_instance",
            false,
        ) {
            return;
        }
        raw_pending_capture_body(false, false);
    }
    #[test]
    fn raw_pending_overflow_during_capture_preserves_untouched_instance() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::raw_pending_overflow_during_capture_preserves_untouched_instance",
            false,
        ) {
            return;
        }
        raw_pending_capture_body(true, false);
    }

    #[test]
    fn missing_clap_separates_save_and_export_with_identical_targets() {
        let (base, track, _) = fixture();
        let master = TrackId::from_uuid(uuid::Uuid::from_u128(0xac05));
        let mut bus = CommandBus::new(
            Project::new(
                base.project().meta().clone(),
                vec![
                    float_core::Track::new(master, float_core::TrackKind::Master, "Master"),
                    base.project().tracks()[0].clone(),
                ],
                float_core::MixerState::new(Some(master)),
                vec![],
            )
            .unwrap(),
        );
        drop(base);
        let missing = InstanceId::from_uuid(uuid::Uuid::from_u128(0xac04));
        bus.apply_batch(
            Batch::new(
                "missing",
                vec![Command::InsertEffect(float_core::InsertEffect {
                    track,
                    instance: missing,
                    plugin_id: "clap:test.missing".into(),
                    at: 2,
                })],
            ),
            service_user_context(
                10,
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
            ),
        )
        .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut service = EngineService::new_music_making_with_external_clap(
            bus,
            PlaybackMedia::new(),
            16,
            dir.path(),
            vec![],
            crate::ExternalClapCatalog {
                directories: vec![],
                cache_directory: dir.path().join("cache"),
            },
        )
        .unwrap();
        assert_eq!(service.export_clap_instances(), [missing]);
        // Do not poll the worker between requests: admission must not depend on
        // how quickly the two native children answer. The missing CLAP has no target.
        let mut worker = crate::plugin_capture::PluginCaptureWorker::spawn().unwrap();
        let mut pending = None;
        dispatch_plugin_capture(
            &mut service,
            &mut worker,
            &mut pending,
            PendingSaveIntent::Save {
                project_dir: dir.path().to_owned(),
                app_version: "test".into(),
                context: None,
                expected_revision: None,
                response: mpsc::sync_channel(1).0,
            },
        );
        assert_eq!(pending.as_ref().unwrap().origins.len(), 2);
        let (response, reply) = mpsc::sync_channel(1);
        dispatch_plugin_capture(
            &mut service,
            &mut worker,
            &mut pending,
            PendingSaveIntent::Export {
                config: ExportConfig {
                    output_path: dir.path().join("mix.wav"),
                    target_hz: 48_000,
                    bits_per_sample: 24,
                    range_kind: "all".into(),
                    is_stem: false,
                    tail_seconds: 0.,
                },
                strict_override: None,
                progress_callback: Box::new(|_| {}),
                response,
            },
        );
        assert!(matches!(
            reply.try_recv(),
            Ok(Err(EngineServiceError::PluginCaptureBusy))
        ));
        assert!(worker.shutdown());
    }

    fn fixture() -> (EngineService, TrackId, Vec<InstanceId>) {
        let sr = 48_000;
        let meta = float_core::ProjectMeta::new(
            1,
            float_core::ProjectId::from_uuid(uuid::Uuid::from_u128(0xac00)),
            sr,
            float_core::TempoMap::constant(sr, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let track_id = TrackId::from_uuid(uuid::Uuid::from_u128(0xac01));
        let instances = vec![
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xac02)),
            InstanceId::from_uuid(uuid::Uuid::from_u128(0xac03)),
        ];
        let effects = instances
            .iter()
            .map(|id| {
                let mut effect = float_core::EffectInstance::new(
                    *id,
                    float_core::PluginId {
                        backend: PluginBackendKind::Vst3,
                        id: "dev.floatdaw.sandbox-gain-test".into(),
                    },
                    "Capture test plug-in",
                    0,
                );
                effect.set_param("vst3:0".into(), 0.25);
                effect
            })
            .collect();
        let track = float_core::Track::from_parts(
            track_id,
            float_core::TrackKind::Audio,
            "Capture fixture",
            Vec::new(),
            effects,
            Vec::new(),
            float_core::TrackMixState::default(),
        );
        let project = Project::new(
            meta,
            vec![track],
            float_core::MixerState::default(),
            Vec::new(),
        )
        .unwrap();
        (
            EngineService::new(CommandBus::new(project), PlaybackMedia::new(), 16).unwrap(),
            track_id,
            instances,
        )
    }

    type StartedFixture = (
        Arc<EngineServiceThread>,
        RtProcessor,
        mpsc::Receiver<()>,
        mpsc::SyncSender<()>,
        Arc<AtomicUsize>,
        TrackId,
        Vec<InstanceId>,
    );

    fn blocked_fixture(panic: bool) -> StartedFixture {
        blocked_fixture_with_hook(panic, None)
    }

    fn blocked_fixture_with_hook(
        panic: bool,
        hook: Option<Arc<crate::plugin_capture::TestCaptureJob>>,
    ) -> StartedFixture {
        blocked_fixture_mode(panic, hook, true)
    }

    fn calibrate_direct_fixture(service: &mut EngineService) -> RtProcessor {
        let before = service.snapshot();
        let cursor = service.bus.history_cursor();
        let history = service.bus.shared_history();
        let targets = service
            .runtime
            .sandbox_capture_targets(service.bus.project());
        let mut rt = service.take_rt_processor().unwrap();
        calibrate_capture_fixture(&mut rt, &targets);
        assert_eq!(before.project(), service.bus.project());
        assert_eq!(before.revision(), service.bus.revision());
        assert_eq!(cursor, service.bus.history_cursor());
        assert!(Arc::ptr_eq(&history, &service.bus.shared_history()));
        rt
    }

    fn spawn_healthy_fixture(engine: EngineService) -> (EngineServiceThread, RtProcessor) {
        let targets = engine.runtime.sandbox_capture_targets(engine.bus.project());
        let before = engine.snapshot();
        let (service, mut rt) = EngineServiceThread::spawn(engine).unwrap();
        calibrate_capture_fixture(&mut rt, &targets);
        let after = service.snapshot().unwrap();
        assert_eq!(before.project(), after.project());
        assert_eq!(before.revision(), after.revision());
        (service, rt)
    }

    fn calibrate_capture_fixture(
        rt: &mut RtProcessor,
        targets: &[crate::plugin_capture::SandboxCaptureTarget],
    ) {
        let before: Vec<_> = targets
            .iter()
            .map(|target| {
                assert!(
                    target.chain.has_child_process(),
                    "real same-WT helper required"
                );
                target.chain.input_submission_sequence_for_test()
            })
            .collect();
        let mut output = [0.0; 256];
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        for (target, seed) in targets.iter().zip(before) {
            assert!(
                target.chain.input_submission_sequence_for_test() > seed,
                "actual callback publication"
            );
            let token = loop {
                if target.chain.input_submission_completed_for_test()
                    && let Some(token) = target.chain.editor_capture_token()
                {
                    break token;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "exact successful receipt/Empty input ownership required"
                );
                std::thread::yield_now();
            };
            // Token validation compares the successful output's complete identity
            // with the submitted input. A command ACK or queue drain is not enough.
            assert!(target.chain.editor_capture_token_is_current(token));
            let bytes = target.chain.save_state().unwrap();
            assert_eq!(&bytes[..4], b"FDGS");
            assert_eq!(f64::from_le_bytes(bytes[4..12].try_into().unwrap()), 0.25);
            assert!(target.chain.editor_capture_token_is_current(token));
        }
    }

    fn blocked_fixture_mode(
        panic: bool,
        hook: Option<Arc<crate::plugin_capture::TestCaptureJob>>,
        healthy: bool,
    ) -> StartedFixture {
        let (mut service, track, instances) = fixture();
        let deadline = hook.as_ref().map_or_else(
            || std::time::Instant::now() + Duration::from_secs(30),
            |hook| hook.deadline,
        );
        service.capture_test_next = hook;
        let (entered, started) = mpsc::sync_channel(1);
        let (release, blocked) = mpsc::sync_channel(1);
        let count = Arc::new(AtomicUsize::new(0));
        let calls = Arc::clone(&count);
        let captured_ids = instances.clone();
        service.capture_job_override = Some(Box::new(move || {
            calls.fetch_add(1, Ordering::AcqRel);
            entered.send(()).unwrap();
            blocked
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .unwrap();
            assert!(!panic, "capture panic fixture");
            crate::graph::ExternalPluginStateCapture {
                states: captured_ids
                    .into_iter()
                    .map(|id| (id, b"barrier-captured-state".to_vec()))
                    .collect(),
                failed_instances: Vec::new(),
                no_clap_state: Vec::new(),
                sandbox_boundaries: Vec::new(),
            }
        }));
        let targets = service
            .runtime
            .sandbox_capture_targets(service.bus.project());
        let before = service.snapshot();
        let (service, mut rt) = EngineServiceThread::spawn(service).unwrap();
        if healthy {
            calibrate_capture_fixture(&mut rt, &targets);
            let after = service.snapshot().unwrap();
            assert_eq!(before.project(), after.project());
            assert_eq!(before.revision(), after.revision());
        }
        (
            Arc::new(service),
            rt,
            started,
            release,
            count,
            track,
            instances,
        )
    }

    fn save_async(
        service: &EngineServiceThread,
        path: &Path,
    ) -> mpsc::Receiver<Result<EngineSaveResult, EngineServiceError>> {
        let (response, result) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Save {
                project_dir: path.to_owned(),
                app_version: "capture-test".into(),
                context: None,
                expected_revision: None,
                response,
            })
            .unwrap();
        result
    }

    fn snapshot_while_blocked(service: &EngineServiceThread) -> EngineSnapshot {
        let (response, result) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Snapshot { response })
            .unwrap();
        // Liveness timeout only: the worker barrier, not elapsed time, proves concurrency.
        result
            .recv_timeout(Duration::from_secs(2))
            .expect("Service queries must progress while capture is blocked")
    }

    fn edit(service: &EngineServiceThread, command: Command) {
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service
            .apply_batch(
                Batch::new("capture concurrent edit", vec![command]),
                service_user_context(10, policy),
            )
            .unwrap();
    }

    #[test]
    fn revision_fenced_save_captures_the_matching_snapshot() {
        let (engine, _, _) = fixture();
        let (service, rt) = spawn_healthy_fixture(engine);
        let dir = tempfile::tempdir().unwrap();
        let inspected = service.snapshot().unwrap().revision();
        let saved = service
            .save_project_with_context_at_revision(
                dir.path(),
                "capture-test",
                None,
                Some(inspected),
            )
            .unwrap();
        assert!(!saved.plugin_state_capture_deferred);
        assert!(!saved.plugin_state_capture_incomplete);
        assert_eq!(
            saved.manifest().project_revision(),
            service.snapshot().unwrap().revision()
        );
        assert!(
            float_persist::load_project(dir.path())
                .into_loaded()
                .is_some()
        );
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn save_result_keeps_its_exact_plugin_refs_after_a_later_commit() {
        let (mut engine, _, instances) = fixture();
        let saved_state = b"snapshot captured by first save".to_vec();
        let saved_hash = blake3::hash(&saved_state).to_hex().to_string();
        let captured_instances = instances.clone();
        engine.capture_job_override =
            Some(Box::new(move || crate::graph::ExternalPluginStateCapture {
                states: captured_instances
                    .into_iter()
                    .map(|instance| (instance, saved_state.clone()))
                    .collect(),
                failed_instances: Vec::new(),
                no_clap_state: Vec::new(),
                sandbox_boundaries: Vec::new(),
            }));
        let (service, rt) = spawn_healthy_fixture(engine);
        let dir = tempfile::tempdir().unwrap();
        let saved = service.save_project(dir.path(), "capture-test").unwrap();
        let saved_refs = saved.saved_plugin_states().to_vec();
        assert_eq!(saved_refs.len(), instances.len());
        assert!(
            saved_refs
                .iter()
                .all(|(_, state_ref)| state_ref.hash == saved_hash)
        );
        let persisted = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        let persisted_refs = plugin_state_refs(persisted.project());
        assert_eq!(persisted_refs, saved_refs);

        let later_hash = blake3::hash(b"state from a later edit")
            .to_hex()
            .to_string();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service
            .apply_batch(
                Batch::new(
                    "advance project after save",
                    vec![Command::LoadPluginPreset(float_core::LoadPluginPreset {
                        instance: instances[0],
                        preset_ref: later_hash.clone(),
                        clear_parameter_overrides: false,
                    })],
                ),
                service_user_context(12, policy),
            )
            .unwrap();
        let current = service.snapshot().unwrap();
        let current_ref = current
            .project()
            .tracks()
            .iter()
            .flat_map(|track| track.chain())
            .find(|effect| effect.id() == instances[0])
            .unwrap()
            .state_ref()
            .unwrap();
        assert_eq!(current_ref.hash, later_hash);
        assert!(
            saved
                .saved_plugin_states()
                .iter()
                .all(|(_, state_ref)| state_ref.hash == saved_hash)
        );
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn revision_fenced_save_rejects_before_starting_plugin_capture() {
        let (service, rt, started, release, count, _, instances) = blocked_fixture(false);
        let dir = tempfile::tempdir().unwrap();
        let inspected = service.snapshot().unwrap().revision();
        edit(
            &service,
            Command::SetEffectParam(float_core::SetEffectParam {
                instance: instances[0],
                param_id: "vst3:0".into(),
                value: 0.75,
            }),
        );
        let before = service.snapshot().unwrap();
        let error = service
            .save_project_with_context_at_revision(
                dir.path(),
                "capture-test",
                None,
                Some(inspected),
            )
            .unwrap_err();
        assert!(matches!(error,
            EngineServiceThreadError::Service(EngineServiceError::Command(CommandError::StaleDraft { base, current }))
                if base == inspected.get() && current == before.revision().get()));
        assert_eq!(count.load(Ordering::Acquire), 0);
        assert!(matches!(started.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let after = service.snapshot().unwrap();
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.project(), before.project());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        drop(release);
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn revision_fenced_save_rejects_changes_while_capture_is_pending() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::revision_fenced_save_rejects_changes_while_capture_is_pending",
            false,
        ) {
            return;
        }
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, count, _, instances) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let inspected = service.snapshot().unwrap().revision();
        let (response, result) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Save {
                project_dir: dir.path().to_owned(),
                app_version: "capture-test".into(),
                context: None,
                expected_revision: Some(inspected),
                response,
            })
            .unwrap();
        started.recv_timeout(remaining(job.deadline)).unwrap();
        edit(
            &service,
            Command::SetEffectParam(float_core::SetEffectParam {
                instance: instances[0],
                param_id: "vst3:0".into(),
                value: 0.75,
            }),
        );
        let before = service.snapshot().unwrap();
        let fence = completion_fence(&service, &job);
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        assert!(
            matches!(result.recv_timeout(Duration::from_secs(2)).unwrap(),
            Err(EngineServiceError::Command(CommandError::StaleDraft { base, current }))
                if base == inspected.get() && current == before.revision().get())
        );
        assert_eq!(count.load(Ordering::Acquire), 1);
        let after = service.snapshot().unwrap();
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.project(), before.project());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        assert!(
            service.transport().play(),
            "rejected save releases the capture reservation"
        );
        service.transport().stop();
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn handoff_edit_freeze_rejects_late_commands_but_keeps_the_final_snapshot_stable() {
        let (engine, track, _) = fixture();
        let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
        assert!(service.transport().play());
        let gate = service.freeze_project_edits().unwrap();
        assert!(!service.transport().is_playing());
        assert!(!service.transport().play());
        assert!(!service.transport().seek(4096));

        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        let result = service.apply_batch(
            Batch::new(
                "edit after handoff freeze",
                vec![Command::RenameTrack(float_core::RenameTrack {
                    track,
                    name: "must be rejected".into(),
                })],
            ),
            service_user_context(10, policy),
        );
        assert!(matches!(
            result,
            Err(EngineServiceThreadError::Service(
                EngineServiceError::ProjectEditsFrozen
            ))
        ));
        assert_eq!(
            service.snapshot().unwrap().project().tracks()[0].name(),
            "Capture fixture"
        );

        gate.release().unwrap();
        assert!(service.transport().play());
        service.transport().stop();
        edit(
            &service,
            Command::RenameTrack(float_core::RenameTrack {
                track,
                name: "editing resumed".into(),
            }),
        );
        let dropped_gate = service.freeze_project_edits().unwrap();
        drop(dropped_gate);
        edit(
            &service,
            Command::RenameTrack(float_core::RenameTrack {
                track,
                name: "editing resumed after drop".into(),
            }),
        );
        assert_eq!(
            service.snapshot().unwrap().project().tracks()[0].name(),
            "editing resumed after drop"
        );
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn handoff_edit_freeze_allows_automation_touch_end_to_release_an_active_touch() {
        let (engine, track, _) = fixture();
        let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
        let target = AutomationTarget::TrackFader { track };
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service
            .apply_batch(
                Batch::new(
                    "add active fader automation",
                    vec![Command::AddAutomationPoint(
                        float_core::AddAutomationPoint {
                            target: format!("track:{}:fader", track.as_uuid()),
                            at: float_core::ClipPlacement::Musical {
                                start: float_core::BeatTick::ZERO,
                            },
                            value: -6.0,
                            curve: None,
                        },
                    )],
                ),
                service_user_context(10, policy),
            )
            .unwrap();

        let before_rejections = service.snapshot().unwrap();
        for value in [9.0, -90.001, 6.001, f64::NAN, f64::INFINITY] {
            assert!(
                !service
                    .preview_automation_value(target.clone(), value, false)
                    .unwrap(),
                "invalid fader preview {value} must be rejected",
            );
        }
        let after_rejections = service.snapshot().unwrap();
        assert_eq!(after_rejections.revision(), before_rejections.revision());
        assert_eq!(after_rejections.project(), before_rejections.project());

        for value in [-90.0, 6.0] {
            assert!(
                service
                    .preview_automation_value(target.clone(), value, false)
                    .unwrap()
            );
        }

        assert!(
            service
                .preview_automation_value(target.clone(), -3.0, false)
                .unwrap()
        );
        let gate = service.freeze_project_edits().unwrap();
        assert!(
            !service
                .preview_automation_value(target.clone(), -1.0, false)
                .unwrap()
        );
        assert!(
            service
                .preview_automation_value(target.clone(), -120.0, true)
                .unwrap()
        );

        gate.release().unwrap();
        assert!(
            service
                .preview_automation_value(target, -2.0, false)
                .unwrap()
        );
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn handoff_seal_allows_final_save_then_rejects_all_later_writes() {
        let (engine, _, _) = fixture();
        let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
        let gate = service.freeze_project_edits().unwrap();
        let dir = tempfile::tempdir().unwrap();

        let saved = service.save_project(dir.path(), "handoff-test").unwrap();
        assert!(!saved.plugin_state_capture_deferred);
        assert!(dir.path().join("project.json").is_file());

        gate.seal_for_handoff().unwrap();
        assert!(matches!(
            service.save_project(dir.path(), "handoff-test"),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::ProjectWritesSealed
            ))
        ));
        assert!(matches!(
            service.autosave_project_status(dir.path(), "handoff-test", 1, 2),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::ProjectWritesSealed
            ))
        ));
        gate.release().unwrap();
        service.save_project(dir.path(), "handoff-test").unwrap();
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn handoff_seal_waits_for_a_final_capture_to_settle() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::handoff_seal_waits_for_a_final_capture_to_settle",
            false,
        ) {
            return;
        }
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, _, _, _) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let gate = service.freeze_project_edits().unwrap();
        let dir = capture_test_watchdog::fixture();
        let save = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();

        assert!(matches!(
            gate.seal_for_handoff(),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::ProjectEditGateBusy
            ))
        ));
        let fence = completion_fence(&service, &job);
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        save.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        gate.seal_for_handoff().unwrap();
        assert!(matches!(
            service.save_project(dir.path(), "handoff-test"),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::ProjectWritesSealed
            ))
        ));
        gate.release().unwrap();
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn handoff_edit_freeze_refuses_to_race_an_inflight_capture() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::handoff_edit_freeze_refuses_to_race_an_inflight_capture",
            false,
        ) {
            return;
        }
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, _, _, _) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let save = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();

        assert!(matches!(
            service.freeze_project_edits(),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::ProjectEditGateBusy
            ))
        ));
        let fence = completion_fence(&service, &job);
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        save.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        let gate = service.freeze_project_edits().unwrap();
        gate.release().unwrap();
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn handoff_edit_freeze_refuses_an_active_recording_until_it_stops() {
        let (engine, _, _) = fixture();
        let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
        let recording = service.transport().begin_recording().unwrap();
        assert!(matches!(
            service.freeze_project_edits(),
            Err(EngineServiceThreadError::Service(
                EngineServiceError::ProjectEditGateBusy
            ))
        ));
        drop(recording);
        let gate = service.freeze_project_edits().unwrap();
        gate.release().unwrap();
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    // One shared nonRT deadline tests eventual progress, not a two-second Save SLA.
    // Each original two-second reply assertion still runs after the true fence.
    fn remaining(deadline: std::time::Instant) -> Duration {
        deadline.saturating_duration_since(std::time::Instant::now())
    }

    fn completion_fence(
        service: &EngineServiceThread,
        job: &Arc<crate::plugin_capture::TestCaptureJob>,
    ) -> mpsc::Receiver<bool> {
        let (response, receipt) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::CaptureCompletionFence {
                job: Arc::clone(job),
                response,
            })
            .unwrap();
        receipt
    }

    // Completion acknowledges this job's actual publication and all Service reply
    // enqueues, not the completeness of its plugin blobs. An incomplete Save still
    // completes; that negative outcome is asserted independently on the real reply.
    fn observed_capture_job() -> (
        Arc<crate::plugin_capture::TestCaptureJob>,
        mpsc::Receiver<()>,
    ) {
        let (receipt, published) = mpsc::sync_channel(1);
        let (_advance, advances) = mpsc::channel();
        let job = Arc::new(crate::plugin_capture::TestCaptureJob::new(
            std::time::Instant::now() + Duration::from_secs(30),
            receipt,
            None,
            advances,
        ));
        (job, published)
    }

    fn await_capture_completion(
        job: &crate::plugin_capture::TestCaptureJob,
        published: mpsc::Receiver<()>,
        fence: mpsc::Receiver<bool>,
    ) {
        published.recv_timeout(remaining(job.deadline)).unwrap();
        assert!(job.published.load(Ordering::Acquire));
        assert!(
            fence.recv_timeout(remaining(job.deadline)).unwrap(),
            "fence must acknowledge this job, after persistence, guard release and reply enqueue"
        );
    }

    fn completion_phases(fail_writes: bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let (receipt, published) = mpsc::sync_channel(1);
        let (phase, phases) = mpsc::channel();
        let (advance, advances) = mpsc::channel();
        let job = Arc::new(crate::plugin_capture::TestCaptureJob::new(
            deadline,
            receipt,
            Some(phase),
            advances,
        ));
        let (service, rt, started, release, count, _, _) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let path = dir.path().join("project");
        if fail_writes {
            // A real file occupying the directory forces the real persistence APIs to fail.
            std::fs::write(&path, b"directory obstruction").unwrap();
        }
        let first = save_async(&service, &path);
        started.recv_timeout(remaining(deadline)).unwrap();
        let second = save_async(&service, &path);
        let (response, autosave) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Autosave {
                project_dir: path.clone(),
                base_manifest_hash: None,
                app_version: "completion-fence".into(),
                sequence: 1,
                max_generations: 2,
                response,
            })
            .unwrap();
        let fence = completion_fence(&service, &job);
        snapshot_while_blocked(&service); // registration and both coalesced intents accepted
        assert!(
            matches!(fence.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "capture: premature readiness"
        );
        assert!(!job.published.load(Ordering::Acquire));
        release.send(()).unwrap();
        assert_eq!(phases.recv_timeout(remaining(deadline)).unwrap(), "publish");
        assert!(
            matches!(fence.try_recv(), Err(mpsc::TryRecvError::Empty)),
            "publish: premature readiness"
        );
        assert!(matches!(
            published.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
        assert!(!job.published.load(Ordering::Acquire));
        advance.send(()).unwrap();
        published.recv_timeout(remaining(deadline)).unwrap();
        assert!(job.published.load(Ordering::Acquire));
        for phase in ["save", "save", "autosave", "guard", "responses"] {
            assert_eq!(phases.recv_timeout(remaining(deadline)).unwrap(), phase);
            assert!(
                matches!(fence.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "{phase}: premature readiness"
            );
            assert!(
                matches!(first.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "{phase}: first reply too early"
            );
            assert!(
                matches!(second.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "{phase}: second reply too early"
            );
            assert!(
                matches!(autosave.try_recv(), Err(mpsc::TryRecvError::Empty)),
                "{phase}: autosave reply too early"
            );
            assert_eq!(
                service.transport().plugin_state_capture_active(),
                phase != "responses"
            );
            if !fail_writes {
                if phase == "autosave" {
                    assert!(float_persist::load_project(&path).into_loaded().is_some());
                    assert!(float_persist::latest_valid_autosave(&path).is_none());
                }
                if phase == "guard" {
                    assert!(float_persist::latest_valid_autosave(&path).is_some());
                }
            }
            advance.send(()).unwrap();
        }
        assert!(fence.recv_timeout(remaining(deadline)).unwrap());
        // Fence acknowledgement means each response is already queued, not merely imminent.
        for result in [first.try_recv().unwrap(), second.try_recv().unwrap()] {
            if fail_writes {
                assert!(
                    matches!(result, Err(EngineServiceError::Save(_))),
                    "{result:?}"
                );
            } else {
                assert!(!result.unwrap().plugin_state_capture_incomplete);
            }
        }
        let result = autosave.try_recv().unwrap();
        if fail_writes {
            assert!(
                matches!(result, Err(EngineServiceError::Save(_))),
                "{result:?}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"directory obstruction");
        } else {
            assert!(!result.unwrap().plugin_state_capture_incomplete);
        }
        assert_eq!(count.load(Ordering::Acquire), 1);
        assert!(!service.transport().plugin_state_capture_active());
        assert!(service.transport().play());
        service.transport().stop();
        // Late registration binds to this completed job; another token cannot masquerade as it.
        assert!(
            completion_fence(&service, &job)
                .recv_timeout(remaining(deadline))
                .unwrap()
        );
        let (tx, _rx) = mpsc::sync_channel(1);
        let (_release, held) = mpsc::channel();
        let foreign = Arc::new(crate::plugin_capture::TestCaptureJob::new(
            deadline, tx, None, held,
        ));
        assert!(
            !completion_fence(&service, &foreign)
                .recv_timeout(remaining(deadline))
                .unwrap()
        );
        drop(rt);
        service.shutdown_shared().unwrap();
        drop(service);
    }

    fn discarded_observers(publication: bool, fence: bool, save: bool) {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let (receipt, published) = mpsc::sync_channel(1);
        let (_advance, advances) = mpsc::channel();
        let job = Arc::new(crate::plugin_capture::TestCaptureJob::new(
            deadline, receipt, None, advances,
        ));
        let (service, rt, started, release, count, _, _) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let first = save_async(&service, dir.path());
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = save_async(&service, dir.path());
        let observed_fence = completion_fence(&service, &job);
        snapshot_while_blocked(&service);
        let published = if publication {
            drop(published);
            None
        } else {
            Some(published)
        };
        let first = if save {
            drop(first);
            None
        } else {
            Some(first)
        };
        let observed_fence = if fence {
            drop(observed_fence);
            None
        } else {
            Some(observed_fence)
        };
        release.send(()).unwrap();
        if let Some(published) = published {
            published.recv_timeout(remaining(deadline)).unwrap();
        }
        second.recv_timeout(remaining(deadline)).unwrap().unwrap();
        // A FIFO query observes the Service after persistence and reply enqueue attempts.
        snapshot_while_blocked(&service);
        assert!(job.published.load(Ordering::Acquire));
        if let Some(first) = first {
            first.try_recv().unwrap().unwrap();
        }
        if let Some(fence) = observed_fence {
            if save {
                assert!(matches!(fence.try_recv(), Err(mpsc::TryRecvError::Empty)));
            } else {
                assert!(fence.recv_timeout(remaining(deadline)).unwrap());
            }
        }
        // Late fence must never report true after any actual reply enqueue failed.
        let late = completion_fence(&service, &job);
        snapshot_while_blocked(&service);
        if save {
            assert!(matches!(late.try_recv(), Err(mpsc::TryRecvError::Empty)));
        } else {
            assert!(late.recv_timeout(remaining(deadline)).unwrap());
        }
        assert_eq!(count.load(Ordering::Acquire), 1);
        assert!(
            float_persist::load_project(dir.path())
                .into_loaded()
                .is_some()
        );
        assert!(!service.transport().plugin_state_capture_active());
        assert!(service.transport().play());
        service.transport().stop();
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn dropped_publication_observer_preserves_capture_and_shutdown() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::dropped_publication_observer_preserves_capture_and_shutdown",
            false,
        ) {
            return;
        }
        discarded_observers(true, false, false);
    }

    #[test]
    fn dropped_completion_fence_preserves_capture_and_shutdown() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::dropped_completion_fence_preserves_capture_and_shutdown",
            false,
        ) {
            return;
        }
        discarded_observers(false, true, false);
    }

    #[test]
    fn dropped_save_reply_does_not_acknowledge_completion_fence() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::dropped_save_reply_does_not_acknowledge_completion_fence",
            false,
        ) {
            return;
        }
        discarded_observers(false, false, true);
    }

    #[test]
    fn dropped_observers_combined_preserve_capture_and_shutdown() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::dropped_observers_combined_preserve_capture_and_shutdown",
            false,
        ) {
            return;
        }
        for (publication, fence, save) in [
            (true, true, false),
            (true, false, true),
            (false, true, true),
            (true, true, true),
        ] {
            discarded_observers(publication, fence, save);
        }
    }

    #[test]
    fn capture_completion_fence_holds_every_real_phase() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::capture_completion_fence_holds_every_real_phase",
            false,
        ) {
            return;
        }
        completion_phases(false);
    }

    #[test]
    fn capture_completion_fence_preserves_real_filesystem_errors_and_cleanup() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::capture_completion_fence_preserves_real_filesystem_errors_and_cleanup",
            false,
        ) {
            return;
        }
        completion_phases(true);
    }

    #[test]
    fn blocked_capture_allows_query_edit_coalesces_saves_and_persists_latest_arrangement() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::blocked_capture_allows_query_edit_coalesces_saves_and_persists_latest_arrangement",
            false,
        ) {
            return;
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        let (receipt, published) = mpsc::sync_channel(1);
        let (_release, advances) = mpsc::channel();
        let job = Arc::new(crate::plugin_capture::TestCaptureJob::new(
            deadline, receipt, None, advances,
        ));
        let (service, rt, started, release, count, track, _) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let first = save_async(&service, dir.path());
        started.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(!service.transport().play());
        assert_eq!(
            snapshot_while_blocked(&service).project().tracks()[0].name(),
            "Capture fixture"
        );
        let second = save_async(&service, dir.path());
        let (response, autosave) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Autosave {
                project_dir: dir.path().to_owned(),
                base_manifest_hash: None,
                app_version: "capture-test".into(),
                sequence: 1,
                max_generations: 2,
                response,
            })
            .unwrap();
        snapshot_while_blocked(&service); // FIFO barrier: Save and Autosave joined the pending request.
        edit(
            &service,
            Command::RenameTrack(float_core::RenameTrack {
                track,
                name: "Edited during save".into(),
            }),
        );
        assert_eq!(
            snapshot_while_blocked(&service).project().tracks()[0].name(),
            "Edited during save"
        );
        release.send(()).unwrap();
        published.recv_timeout(remaining(deadline)).unwrap();
        assert!(
            completion_fence(&service, &job)
                .recv_timeout(remaining(deadline))
                .unwrap()
        );
        assert!(
            !first
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .plugin_state_capture_incomplete
        );
        assert!(
            !second
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .plugin_state_capture_incomplete
        );
        assert_eq!(count.load(Ordering::Acquire), 1);
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        assert_eq!(loaded.project().tracks()[0].name(), "Edited during save");
        autosave
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        let autosaved = float_persist::latest_valid_autosave(dir.path()).unwrap();
        assert_eq!(
            autosaved.loaded.project().tracks()[0].name(),
            "Edited during save"
        );
        assert_eq!(autosaved.revision, service.snapshot().unwrap().revision());
        assert!(!service.transport().plugin_state_capture_active());
        assert!(service.transport().play());
        service.transport().stop();
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn changed_then_undone_instance_drops_stale_blob_but_retains_other_captures_and_redo() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::changed_then_undone_instance_drops_stale_blob_but_retains_other_captures_and_redo",
            false,
        ) {
            return;
        }
        stale_blob_undo_redo_body();
    }

    #[test]
    fn stale_blob_undo_redo_watchdog_reaps_real_checkpoint_stall() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::stale_blob_undo_redo_watchdog_reaps_real_checkpoint_stall",
            true,
        ) {
            return;
        }
        stale_blob_undo_redo_body();
    }

    fn stale_blob_undo_redo_body() {
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, _, _, instances) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let save = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();
        edit(
            &service,
            Command::SetEffectParam(float_core::SetEffectParam {
                instance: instances[0],
                param_id: "vst3:0".into(),
                value: 0.75,
            }),
        );
        service
            .undo(
                CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                true,
            )
            .unwrap();
        assert_eq!(
            snapshot_while_blocked(&service).project().tracks()[0].chain()[0].params()["vst3:0"],
            0.25
        );
        let fence = completion_fence(&service, &job);
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        assert!(
            save.recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .plugin_state_capture_incomplete
        );
        let snapshot = service.snapshot().unwrap();
        assert!(
            snapshot.project().tracks()[0].chain()[0]
                .state_ref()
                .is_none()
        );
        assert!(
            snapshot.project().tracks()[0].chain()[1]
                .state_ref()
                .is_some()
        );
        assert!(snapshot.can_redo());
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        let effects = loaded.project().tracks()[0].chain();
        assert_eq!(effects[0].id(), instances[0]);
        assert_eq!(effects[1].id(), instances[1]);
        assert_eq!(effects[0].params()["vst3:0"], 0.25);
        assert!(effects[0].state_ref().is_none());
        assert_eq!(
            effects[1].state_ref(),
            snapshot.project().tracks()[0].chain()[1].state_ref()
        );
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), effects[1].state_ref().unwrap()).unwrap(),
            b"barrier-captured-state"
        );
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service.redo(policy.clone(), true).unwrap();
        assert_eq!(
            service.snapshot().unwrap().project().tracks()[0].chain()[0].params()["vst3:0"],
            0.75
        );
        service.undo(policy, true).unwrap();
        assert_eq!(
            service.snapshot().unwrap().project().tracks()[0].chain()[0].params()["vst3:0"],
            0.25
        );

        assert!(!service.transport().plugin_state_capture_active());
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn replacing_processor_during_capture_rejects_its_retained_blob() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::replacing_processor_during_capture_rejects_its_retained_blob",
            false,
        ) {
            return;
        }
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, _, _, instances) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let save = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();
        service.reinstantiate_plugin(Some(instances[0])).unwrap();
        let fence = completion_fence(&service, &job);
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        assert!(
            save.recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .plugin_state_capture_incomplete
        );
        let snapshot = service.snapshot().unwrap();
        assert!(
            snapshot.project().tracks()[0].chain()[0]
                .state_ref()
                .is_none()
        );
        assert!(
            snapshot.project().tracks()[0].chain()[1]
                .state_ref()
                .is_some()
        );
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        // Persistence migrates legacy metadata; every other Project field must survive.
        let p = snapshot.project();
        assert_eq!(p.meta().schema_version(), 1);
        assert_eq!(
            loaded.project().meta().schema_version(),
            float_persist::SCHEMA_VERSION
        );
        let expected_meta = float_core::ProjectMeta::with_meter_map(
            float_persist::SCHEMA_VERSION,
            p.meta().project_id(),
            p.meta().sample_rate(),
            p.meta().tempo_map().clone(),
            p.meta().meter_map().clone(),
        )
        .unwrap();
        let expected = float_core::Project::with_project_state(
            expected_meta,
            p.tracks().to_vec(),
            p.mixer().clone(),
            p.pool().to_vec(),
            p.markers().to_vec(),
            p.creative_intents().to_vec(),
            p.loop_region(),
        )
        .unwrap();
        assert_eq!(loaded.project(), &expected);
        let retained = loaded.project().tracks()[0].chain()[1].state_ref().unwrap();
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), retained).unwrap(),
            b"barrier-captured-state"
        );
        assert!(!service.transport().plugin_state_capture_active());
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn panic_saves_arrangement_as_incomplete_and_releases_transport() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::panic_saves_arrangement_as_incomplete_and_releases_transport",
            false,
        ) {
            return;
        }
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, _, _, _) =
            blocked_fixture_with_hook(true, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let save = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();
        let fence = completion_fence(&service, &job);
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        assert!(
            save.recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
                .plugin_state_capture_incomplete
        );
        assert!(
            float_persist::load_project(dir.path())
                .into_loaded()
                .is_some()
        );
        assert!(service.transport().play());
        drop(rt);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn pending_save_responders_are_bounded_and_shutdown_answers_all() {
        if capture_test_watchdog::run(
            "service::async_plugin_capture_tests::pending_save_responders_are_bounded_and_shutdown_answers_all",
            false,
        ) {
            return;
        }
        let (job, published) = observed_capture_job();
        let (service, rt, started, release, _, _, _) =
            blocked_fixture_with_hook(false, Some(Arc::clone(&job)));
        let dir = capture_test_watchdog::fixture();
        let first = save_async(&service, dir.path());
        started.recv_timeout(remaining(job.deadline)).unwrap();
        let mut accepted = vec![first];
        for _ in 1..MAX_PENDING_SAVE_RESPONDERS {
            accepted.push(save_async(&service, dir.path()));
        }
        let excess = save_async(&service, dir.path());
        assert!(matches!(
            excess.recv_timeout(Duration::from_secs(2)).unwrap(),
            Err(EngineServiceError::PluginCaptureBusy)
        ));
        let fence = completion_fence(&service, &job);
        snapshot_while_blocked(&service); // FIFO: fence registered before Shutdown exits the loop.
        drop(rt);
        let (response, shutdown) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Shutdown { response })
            .unwrap();
        release.send(()).unwrap();
        await_capture_completion(&job, published, fence);
        shutdown
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .unwrap();
        for result in accepted {
            result
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap();
        }
        assert!(!service.transport().plugin_state_capture_active());
        service.join.lock().unwrap().take().unwrap().join().unwrap();
    }
}

#[cfg(test)]
mod imported_media_revision_tests {
    use super::*;
    use float_core::{
        AudioClipContent, Clip, ClipFades, ClipId, ClipPlacement, Db, MixerState, ProjectId,
        ProjectMeta, StretchMode, TimeSignature, Track, TrackKind, TrackMixState,
    };

    #[test]
    fn stale_import_cannot_replace_a_registered_media_buffer_or_change_its_render() {
        let directory = tempfile::tempdir().unwrap();
        let media_id = MediaId::from_uuid(uuid::Uuid::new_v4());
        let source_path = directory.path().join("replacement.wav");
        let replacement: Vec<f32> = (0..256)
            .map(|frame| if frame % 2 == 0 { 0.4 } else { -0.4 })
            .collect();
        float_media::write_f32_wave(&source_path, &replacement, 2, 48_000).unwrap();
        let imported = MediaImportService::new(directory.path(), 48_000)
            .import_wav(&source_path, media_id)
            .unwrap();

        let meta = ProjectMeta::new(
            1,
            ProjectId::from_uuid(uuid::Uuid::new_v4()),
            48_000,
            float_core::TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let track_id = TrackId::from_uuid(uuid::Uuid::new_v4());
        let clip = Clip::new(
            ClipId::from_uuid(uuid::Uuid::new_v4()),
            ClipPlacement::Absolute {
                start: float_core::SampleTime::ZERO,
            },
            float_core::ClipExtent::samples(128).unwrap(),
            float_core::ClipContent::Audio(
                AudioClipContent::new(
                    media_id,
                    float_core::SampleTime::ZERO,
                    128,
                    StretchMode::None,
                )
                .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let track = Track::from_parts(
            track_id,
            TrackKind::Audio,
            "Existing media",
            vec![clip],
            Vec::new(),
            Vec::new(),
            TrackMixState::default(),
        );
        let project = Project::new(
            meta,
            vec![track],
            MixerState::default(),
            vec![imported.asset().clone()],
        )
        .unwrap();
        let existing_samples: Vec<f32> = (0..256)
            .map(|frame| ((frame as f32) * 0.17).sin() * 0.3)
            .collect();
        let existing_buffer =
            float_media::MediaBuffer::new(existing_samples.clone(), 2, 48_000).unwrap();
        let mut media = PlaybackMedia::new();
        media.insert(media_id, existing_buffer.clone());
        let mut service = EngineService::new(CommandBus::new(project.clone()), media, 16).unwrap();
        let existing_peaks = service.peaks[&media_id].clone();
        let before = service.render_project(&project, 0, 128).unwrap();
        assert!(before.samples.iter().any(|sample| sample.abs() > 1e-6));

        let error = service
            .apply_imported_media_many_at_revision(
                vec![imported.clone()],
                Batch::new("stale replacement", Vec::new()),
                ProjectRevision::new(1),
                service_user_context(
                    1,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
                ),
            )
            .unwrap_err();
        assert!(matches!(
            error,
            EngineServiceError::Command(CommandError::StaleDraft {
                base: 1,
                current: 0
            })
        ));
        assert_eq!(service.media[&media_id].samples(), existing_samples);
        assert_eq!(service.peaks[&media_id], existing_peaks);
        assert_eq!(service.render_project(&project, 0, 128).unwrap(), before);

        let collision = service
            .apply_imported_media_many_at_revision(
                vec![imported],
                Batch::new("duplicate replacement", Vec::new()),
                ProjectRevision::new(0),
                service_user_context(
                    2,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
                ),
            )
            .unwrap_err();
        assert!(matches!(
            collision,
            EngineServiceError::ImportedMediaAlreadyRegistered(id) if id == media_id
        ));
        assert_eq!(
            service.media[&media_id].samples(),
            existing_buffer.samples()
        );
        assert_eq!(service.peaks[&media_id], existing_peaks);
        assert_eq!(service.render_project(&project, 0, 128).unwrap(), before);
    }
}

#[cfg(test)]
mod plugin_state_transaction_tests {
    use super::*;
    use float_core::{
        EffectInstance, MixerState, PluginId, ProjectId, ProjectMeta, TimeSignature, Track,
        TrackKind, TrackMixState,
    };

    fn tid(n: u128) -> TrackId {
        TrackId::from_uuid(uuid::Uuid::from_u128(n))
    }
    fn iid(n: u128) -> InstanceId {
        InstanceId::from_uuid(uuid::Uuid::from_u128(n))
    }
    include!("service/clap_parameter_undo_tests.rs");
    include!("service/clap_save_pending_tests.rs");
    include!("service/clap_application_receipt_tests.rs");

    #[cfg(target_os = "macos")]
    fn reversible_au_fixture() -> (EngineService, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let plugin = "aufx:lpas:appl";
        let descriptor = float_au::AuDescriptor::from_stable_id(plugin).unwrap();
        let mut au = float_au::AuProcessor::instantiate(&descriptor, 48_000.0, 64).unwrap();
        au.set_parameter(0, 500.0, 0).unwrap();
        let saved = float_persist::store_plugin_state(dir.path(), &au.state().unwrap()).unwrap();
        let effect = EffectInstance::new(
            iid(10),
            PluginId {
                backend: PluginBackendKind::Au,
                id: plugin.into(),
            },
            "lowpass",
            0,
        );
        let meta = ProjectMeta::new(
            float_persist::SCHEMA_VERSION,
            ProjectId::from_uuid(uuid::Uuid::new_v4()),
            48000,
            float_core::TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let track = Track::from_parts(
            tid(1),
            TrackKind::Audio,
            "AU",
            vec![],
            vec![effect],
            vec![],
            TrackMixState::default(),
        );
        let project = Project::new(meta, vec![track], MixerState::default(), vec![]).unwrap();
        let mut bus = CommandBus::new(project);
        bus.apply_batch(
            Batch::new(
                "Saved A",
                vec![Command::LoadPluginPreset(float_core::LoadPluginPreset {
                    instance: iid(10),
                    preset_ref: saved.hash,
                    clear_parameter_overrides: false,
                })],
            ),
            context(),
        )
        .unwrap();
        let service =
            EngineService::new_with_project_dir(bus, PlaybackMedia::new(), 64, dir.path()).unwrap();
        (service, dir)
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review2_undo_then_redo_restores_captured_preset_batch_endpoint() {
        let (fixture, dir) = reversible_au_fixture();
        let original = fixture.project();
        let preset_ref = original.tracks()[0].chain()[0]
            .state_ref()
            .unwrap()
            .hash
            .clone();
        let empty = Track::from_parts(
            tid(1),
            TrackKind::Audio,
            "AU",
            vec![],
            vec![],
            vec![],
            TrackMixState::default(),
        );
        let project = Project::new(
            original.meta().clone(),
            vec![empty],
            MixerState::default(),
            vec![],
        )
        .unwrap();
        fixture.shutdown().unwrap();
        let mut service = EngineService::new_with_project_dir(
            CommandBus::new(project),
            PlaybackMedia::new(),
            64,
            dir.path(),
        )
        .unwrap();
        service
            .apply_batch(
                Batch::new(
                    "Insert and load",
                    vec![
                        Command::InsertEffect(float_core::InsertEffect {
                            track: tid(1),
                            instance: iid(10),
                            plugin_id: "au:aufx:lpas:appl".into(),
                            at: 0,
                        }),
                        Command::LoadPluginPreset(LoadPluginPreset {
                            instance: iid(10),
                            preset_ref,
                            clear_parameter_overrides: false,
                        }),
                    ],
                ),
                context(),
            )
            .unwrap();
        let old = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert_eq!(old.read_parameter(0).unwrap(), 500.0);
        change_opaque_au_state(&old, 2400.0);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service.undo(&policy, false).unwrap();
        assert!(service.project().tracks()[0].chain().is_empty());
        service.redo(&policy, false).unwrap();
        let restored = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert!(!old.same_processor(&restored));
        assert_eq!(restored.read_parameter(0).unwrap(), 2400.0);
        drop((old, restored));
        service.shutdown().unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review2_redo_then_undo_restores_captured_preset_batch_endpoint() {
        let (mut service, _dir) = reversible_au_fixture();
        let preset_ref = service.project().tracks()[0].chain()[0]
            .state_ref()
            .unwrap()
            .hash
            .clone();
        let mut batch = remove_live_effect();
        batch.commands.insert(
            0,
            Command::LoadPluginPreset(LoadPluginPreset {
                instance: iid(10),
                preset_ref,
                clear_parameter_overrides: false,
            }),
        );
        service.apply_batch(batch, context()).unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service.undo(&policy, false).unwrap();
        let old = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert_eq!(old.read_parameter(0).unwrap(), 500.0);
        change_opaque_au_state(&old, 3600.0);
        service.redo(&policy, false).unwrap();
        assert!(service.project().tracks()[0].chain().is_empty());
        service.undo(&policy, false).unwrap();
        let restored = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert!(!old.same_processor(&restored));
        assert_eq!(restored.read_parameter(0).unwrap(), 3600.0);
        // The neighboring pure preset entry is not the outgoing endpoint.
        let preset = service.bus.history()[0].undo_strategy();
        let float_core::UndoStrategy::Snapshot { after, .. } = preset else {
            panic!("expected snapshot")
        };
        assert_ne!(
            after.project().tracks()[0].chain()[0].state_ref(),
            service.project().tracks()[0].chain()[0].state_ref()
        );
        drop((old, restored));
        service.shutdown().unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review2_adjacent_departure_endpoints_can_have_different_captured_hashes() {
        let (mut service, _dir) = reversible_au_fixture();
        let instance = iid(20);
        let load = Command::LoadPluginPreset(LoadPluginPreset {
            instance,
            preset_ref: service.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap()
                .hash
                .clone(),
            clear_parameter_overrides: false,
        });
        service
            .apply_batch(
                Batch::new(
                    "Insert and load",
                    vec![
                        Command::InsertEffect(float_core::InsertEffect {
                            track: tid(1),
                            instance,
                            plugin_id: "au:aufx:lpas:appl".into(),
                            at: 1,
                        }),
                        load.clone(),
                    ],
                ),
                context(),
            )
            .unwrap();
        service
            .apply_batch(
                Batch::new(
                    "Load and remove",
                    vec![
                        load,
                        Command::RemoveEffect(float_core::RemoveEffect {
                            track: tid(1),
                            instance,
                        }),
                    ],
                ),
                context(),
            )
            .unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service.undo(&policy, false).unwrap();
        {
            let editor = service.runtime.native_plugin_editor(instance).unwrap();
            assert_eq!(editor.read_parameter(0).unwrap(), 500.0);
            change_opaque_au_state(&editor, 2400.0);
        }
        service.undo(&policy, false).unwrap();
        service.redo(&policy, false).unwrap();
        {
            let editor = service.runtime.native_plugin_editor(instance).unwrap();
            assert_eq!(editor.read_parameter(0).unwrap(), 2400.0);
            change_opaque_au_state(&editor, 3600.0);
        }
        service.redo(&policy, false).unwrap();
        service.undo(&policy, false).unwrap();
        assert_eq!(
            service
                .runtime
                .native_plugin_editor(instance)
                .unwrap()
                .read_parameter(0)
                .unwrap(),
            3600.0
        );
        service.shutdown().unwrap();
    }

    #[cfg(target_os = "macos")]
    fn recovery_blob_files(root: &Path) -> (Vec<std::ffi::OsString>, Option<Vec<u8>>) {
        let mut names = std::fs::read_dir(root.join(float_persist::PLUGIN_STATE_DIR))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect::<Vec<_>>();
        names.sort_unstable();
        let candidate_path = root.join(float_persist::RECOVERY_GC_CANDIDATES);
        let ledger = match std::fs::read(candidate_path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => panic!("{error}"),
        };
        (names, ledger)
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review2_partial_capture_leaves_blobs_and_gc_ledger_unchanged() {
        let (mut service, dir) = reversible_au_fixture();
        service
            .apply_batch(
                Batch::new(
                    "Second AU",
                    vec![Command::InsertEffect(float_core::InsertEffect {
                        track: tid(1),
                        instance: iid(20),
                        plugin_id: "au:aufx:lpas:appl".into(),
                        at: 1,
                    })],
                ),
                context(),
            )
            .unwrap();
        let first = service.runtime.native_plugin_editor(iid(10)).unwrap();
        let second = service.runtime.native_plugin_editor(iid(20)).unwrap();
        change_opaque_au_state(&first, 2400.0);
        second.chain.mark_editor_capture_uncertain();
        let (states, failed) = {
            let (guard, control, captured) = service
                .runtime
                .capture_plugin_states_for_edit(service.project(), &[], &[iid(10), iid(20)], None)
                .unwrap();
            drop((guard, control));
            (captured.states, captured.failed_instances)
        };
        assert_eq!(states.len(), 1);
        assert_eq!(states[0].0, iid(10));
        assert_eq!(failed, vec![iid(20)]);
        let before = recovery_blob_files(dir.path());
        assert!(!before.0.contains(&std::ffi::OsString::from(
            blake3::hash(&states[0].1).to_hex().as_str()
        )));
        let snapshot = service.snapshot();
        let error = service
            .apply_batch(
                Batch::new(
                    "Remove both AUs",
                    vec![Command::DeleteTrack(float_core::DeleteTrack {
                        track: tid(1),
                    })],
                ),
                context().with_confirmation(false),
            )
            .unwrap_err();
        assert!(
            matches!(
                error,
                EngineServiceError::Command(CommandError::ConfirmationRequired { .. })
            ),
            "{error:?}"
        );
        assert_eq!(service.project(), snapshot.project());
        assert_eq!(service.revision(), snapshot.revision());
        assert_eq!(
            service.snapshot().graph_generation(),
            snapshot.graph_generation()
        );
        assert_eq!(recovery_blob_files(dir.path()), before);
        drop((first, second));
        service.shutdown().unwrap();
    }

    #[cfg(target_os = "macos")]
    thread_local! {
        static BEFORE_RETIREMENT_PUBLICATION: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = std::cell::RefCell::new(None);
    }

    #[cfg(target_os = "macos")]
    pub(super) fn before_retirement_publication_for_test() {
        if let Some(hook) = BEFORE_RETIREMENT_PUBLICATION.take() {
            hook();
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review2_editor_change_before_publication_requires_confirmation() {
        let (mut service, dir) = reversible_au_fixture();
        let editor = service.runtime.native_plugin_editor(iid(10)).unwrap();
        change_opaque_au_state(&editor, 2400.0);
        let before = service.snapshot();
        let files_before = recovery_blob_files(dir.path());
        let edited = editor.clone();
        BEFORE_RETIREMENT_PUBLICATION.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let before = edited.chain.editor_capture_token().unwrap();
                change_opaque_au_state(&edited, 3600.0);
                // Settle a new editor generation without leaving the token uncertain.
                edited.chain.mark_editor_capture_uncertain();
                assert!(edited.chain.acknowledge_editor_external_state_change(0));
                assert!(edited.chain.editor_capture_token().is_some());
                assert!(!edited.chain.editor_capture_token_is_current(before));
            }));
        });
        let result = service.apply_batch(remove_live_effect(), context().with_confirmation(false));
        assert!(
            matches!(
                result,
                Err(EngineServiceError::Command(
                    CommandError::ConfirmationRequired { .. }
                ))
            ),
            "{result:?}"
        );
        assert_eq!(service.revision(), before.revision());
        assert_eq!(service.project(), before.project());
        assert_eq!(
            service.snapshot().graph_generation(),
            before.graph_generation()
        );
        assert_eq!(recovery_blob_files(dir.path()), files_before);
        assert!(
            BEFORE_RETIREMENT_PUBLICATION.with(|hook| hook.borrow().is_none()),
            "must reach the publication fence"
        );
        assert!(
            service
                .runtime
                .native_plugin_editor(iid(10))
                .unwrap()
                .same_processor(&editor)
        );
        drop(editor);
        service.shutdown().unwrap();
    }

    #[cfg(all(target_os = "macos", feature = "test-activation-publisher"))]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review3_external_state_before_publication_requires_confirmation() {
        let (mut service, dir) = reversible_au_fixture();
        let editor = service.runtime.native_plugin_editor(iid(10)).unwrap();
        change_opaque_au_state(&editor, 2400.0);
        let before = service.snapshot();
        let files_before = recovery_blob_files(dir.path());
        let edited = editor.clone();
        BEFORE_RETIREMENT_PUBLICATION.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let token = edited.chain.editor_capture_token().unwrap();
                let descriptor = float_au::AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap();
                let mut vendor =
                    float_au::AuProcessor::instantiate(&descriptor, 48_000.0, 64).unwrap();
                vendor.set_parameter(0, 3600.0, 0).unwrap();
                edited.chain.load_state(&vendor.state().unwrap()).unwrap();
                edited.chain.publish_external_state_for_test();
                assert!(
                    edited.chain.editor_capture_token_is_current(token),
                    "the ordinary Save boundary must still accept this vendor-only change"
                );
            }));
        });
        let result = service.apply_batch(remove_live_effect(), context().with_confirmation(false));
        assert!(
            BEFORE_RETIREMENT_PUBLICATION.with(|hook| hook.borrow().is_none()),
            "must reach the publication fence after capture"
        );
        assert!(
            matches!(
                result,
                Err(EngineServiceError::Command(
                    CommandError::ConfirmationRequired { .. }
                ))
            ),
            "{result:?}"
        );
        let after = service.snapshot();
        assert_eq!(after.revision(), before.revision());
        assert_eq!(after.project(), before.project());
        assert_eq!(after.graph_generation(), before.graph_generation());
        assert_eq!(after.history(), before.history());
        assert_eq!(after.history_cursor, before.history_cursor);
        assert_eq!(recovery_blob_files(dir.path()), files_before);
        let still_live = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert!(still_live.same_processor(&editor));
        assert_eq!(still_live.read_parameter(0).unwrap(), 3600.0);
        drop((editor, still_live));
        service.shutdown().unwrap();
    }

    /// A plug-in that keeps publishing vendor state (for example an animator) must not
    /// make an approved removal impossible: the user's confirmation accepts that the
    /// outgoing state may not be restorable exactly.
    #[cfg(all(target_os = "macos", feature = "test-activation-publisher"))]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review4_approved_removal_succeeds_despite_vendor_state_during_publication() {
        let (mut service, _dir) = reversible_au_fixture();
        let editor = service.runtime.native_plugin_editor(iid(10)).unwrap();
        change_opaque_au_state(&editor, 2400.0);
        let before = service.snapshot();
        let edited = editor.clone();
        BEFORE_RETIREMENT_PUBLICATION.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                edited.chain.publish_external_state_for_test();
            }));
        });
        drop(editor);
        let result = service.apply_batch(remove_live_effect(), context().with_confirmation(true));
        assert!(
            BEFORE_RETIREMENT_PUBLICATION.with(|hook| hook.borrow().is_none()),
            "must reach the publication fence after capture"
        );
        assert!(result.is_ok(), "{result:?}");
        assert!(service.revision() > before.revision());
        assert!(service.runtime.native_plugin_editor(iid(10)).is_none());
        service.shutdown().unwrap();
    }

    #[cfg(all(target_os = "macos", feature = "test-activation-publisher"))]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review2_slow_child_cannot_stall_edit_or_snapshot_past_deadline() {
        use std::process::Command as Process;
        let (engine, _dir) = reversible_au_fixture();
        let editor = engine.runtime.native_plugin_editor(iid(10)).unwrap();
        let pid = editor.chain.child_pid_for_test().to_string();
        let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
        let before = service.snapshot().unwrap();
        assert!(
            Process::new("/bin/kill")
                .args(["-STOP", &pid])
                .status()
                .unwrap()
                .success()
        );
        // Independently resume the fixture, including on the old unbounded path.
        let resume = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(3500));
            assert!(
                Process::new("/bin/kill")
                    .args(["-CONT", &pid])
                    .status()
                    .unwrap()
                    .success()
            );
        });
        let started = Instant::now();
        let (reply, result) = mpsc::sync_channel(1);
        service
            .requests
            .send(ServiceRequest::Apply {
                batch: remove_live_effect(),
                context: context().with_confirmation(false),
                response: reply,
            })
            .unwrap();
        let snapshot = service.snapshot().unwrap();
        let outcome = result.recv_timeout(Duration::from_secs(1)).unwrap();
        let elapsed = started.elapsed();
        resume.join().unwrap();
        if elapsed < Duration::from_millis(2900) {
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                match editor.read_parameter(0) {
                    Ok(value) => {
                        assert_eq!(value, 500.0);
                        break;
                    }
                    Err(error) => assert!(
                        Instant::now() < deadline,
                        "late reply was not drained: {error}"
                    ),
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        drop((rt, editor));
        service.shutdown().unwrap();
        assert!(
            elapsed < Duration::from_millis(2900),
            "edit and snapshot took {elapsed:?}"
        );
        assert!(
            matches!(
                outcome,
                Err(EngineServiceError::Command(
                    CommandError::ConfirmationRequired { .. }
                ))
            ),
            "{outcome:?}"
        );
        assert_eq!(snapshot.revision(), before.revision());
        assert_eq!(snapshot.graph_generation(), before.graph_generation());
    }

    #[cfg(target_os = "macos")]
    fn remove_live_effect() -> Batch {
        Batch::new(
            "Remove",
            vec![Command::RemoveEffect(float_core::RemoveEffect {
                track: tid(1),
                instance: iid(10),
            })],
        )
    }

    #[cfg(target_os = "macos")]
    fn change_opaque_au_state(editor: &crate::NativePluginEditor, value: f64) {
        let descriptor = float_au::AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap();
        let mut vendor = float_au::AuProcessor::instantiate(&descriptor, 48_000.0, 64).unwrap();
        vendor.set_parameter(0, value, 0).unwrap();
        editor.chain.load_state(&vendor.state().unwrap()).unwrap();
        assert_eq!(editor.read_parameter(0).unwrap(), value);
        // Emulate a settled opaque vendor callback, without writing a project parameter.
        assert!(editor.chain.acknowledge_editor_external_state_change(0));
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review_remove_live_au_then_save_and_undo_restores_unsaved_state() {
        let (mut service, dir) = reversible_au_fixture();
        let old = service
            .runtime
            .native_plugin_editor(iid(10))
            .expect("live AU");
        assert_eq!(old.read_parameter(0).unwrap(), 500.0);
        let saved = float_persist::load_plugin_state(
            dir.path(),
            service.project().tracks()[0].chain()[0]
                .state_ref()
                .unwrap(),
        )
        .unwrap();
        change_opaque_au_state(&old, 2400.0);
        let live = states(&service).remove(&iid(10)).unwrap();
        assert_ne!(live, saved);
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service
            .apply_batch(
                remove_live_effect(),
                service_user_context(1, policy.clone()),
            )
            .unwrap();
        assert!(service.project().tracks()[0].chain().is_empty());
        service
            .save_project(dir.path(), "review regression")
            .unwrap();
        service.undo(&policy, false).unwrap();
        let restored = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert!(!old.same_processor(&restored));
        assert_eq!(states(&service)[&iid(10)], live);
        assert_eq!(restored.read_parameter(0).unwrap(), 2400.0);
        // Redo also removes the new processor. Undo must restore its latest
        // unsaved vendor state, not the snapshot taken during the first edit.
        change_opaque_au_state(&restored, 3600.0);
        service.redo(&policy, false).unwrap();
        assert!(service.project().tracks()[0].chain().is_empty());
        service.undo(&policy, false).unwrap();
        assert_eq!(
            service
                .runtime
                .native_plugin_editor(iid(10))
                .unwrap()
                .read_parameter(0)
                .unwrap(),
            3600.0
        );
        drop((old, restored));
        service.shutdown().unwrap();
    }

    /// Saved A -> unsaved opaque B -> load preset C -> Undo must restore B, not A.
    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires the Apple Lowpass Audio Unit and a built float-plugin-host"]
    fn review_preset_load_then_undo_restores_unsaved_live_state() {
        let (mut service, dir) = reversible_au_fixture();
        let saved_a = service.project().tracks()[0].chain()[0]
            .state_ref()
            .unwrap()
            .clone();
        let old = service
            .runtime
            .native_plugin_editor(iid(10))
            .expect("live AU");
        assert_eq!(old.read_parameter(0).unwrap(), 500.0);
        change_opaque_au_state(&old, 2400.0);
        let unsaved_b = states(&service).remove(&iid(10)).unwrap();
        let descriptor = float_au::AuDescriptor::from_stable_id("aufx:lpas:appl").unwrap();
        let mut vendor = float_au::AuProcessor::instantiate(&descriptor, 48_000.0, 64).unwrap();
        vendor.set_parameter(0, 3600.0, 0).unwrap();
        let preset_c =
            float_persist::store_plugin_state(dir.path(), &vendor.state().unwrap()).unwrap();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        service
            .apply_batch(
                Batch::new(
                    "Load C",
                    vec![Command::LoadPluginPreset(LoadPluginPreset {
                        instance: iid(10),
                        preset_ref: preset_c.hash.clone(),
                        clear_parameter_overrides: true,
                    })],
                ),
                service_user_context(1, policy.clone()),
            )
            .unwrap();
        let loaded = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert!(!old.same_processor(&loaded));
        assert_eq!(loaded.read_parameter(0).unwrap(), 3600.0);
        assert_eq!(
            service.project().tracks()[0].chain()[0].state_ref(),
            Some(&preset_c)
        );

        service.undo(&policy, false).unwrap();
        let restored_ref = service.project().tracks()[0].chain()[0]
            .state_ref()
            .unwrap()
            .clone();
        assert_ne!(restored_ref, saved_a, "Undo fell back to the saved state");
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), &restored_ref).unwrap(),
            unsaved_b
        );
        let restored = service.runtime.native_plugin_editor(iid(10)).unwrap();
        assert_eq!(restored.read_parameter(0).unwrap(), 2400.0);
        assert_eq!(states(&service)[&iid(10)], unsaved_b);

        service.redo(&policy, false).unwrap();
        assert_eq!(
            service
                .runtime
                .native_plugin_editor(iid(10))
                .unwrap()
                .read_parameter(0)
                .unwrap(),
            3600.0
        );
        drop((old, loaded, restored));
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires float-self-clap"]
    fn review_deferred_live_removal_requires_confirmation_without_mutation() {
        let (mut service, _dir, rt) = fixture();
        let before = service.snapshot();
        let policy = CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16);
        // Remove the entire track, so no surviving CLAP chain needs a rebuild.
        let batch = Batch::new(
            "Remove track",
            vec![Command::DeleteTrack(float_core::DeleteTrack {
                track: tid(1),
            })],
        );
        assert!(service.transport().play());
        let error = service
            .apply_batch(batch.clone(), service_user_context(1, policy))
            .unwrap_err();
        assert!(
            matches!(
                error,
                EngineServiceError::Command(CommandError::ConfirmationRequired { .. })
            ),
            "{error:?}"
        );
        assert_eq!(service.project(), before.project());
        assert_eq!(service.revision(), before.revision());
        assert!(service.bus.history().is_empty());
        let approved = context().with_confirmation_target_only();
        assert!(matches!(
            service.apply_batch_at_revision(
                batch.clone(),
                ProjectRevision::new(before.revision().get() + 1),
                approved.clone()
            ),
            Err(EngineServiceError::Command(CommandError::StaleDraft { .. }))
        ));
        service
            .apply_batch_at_revision(batch, before.revision(), approved)
            .unwrap();
        assert!(service.project().track(tid(1)).is_none());
        assert_eq!(service.bus.history().len(), 1);
        drop(rt);
        service.shutdown().unwrap();
    }

    fn fixture() -> (EngineService, tempfile::TempDir, RtProcessor) {
        fixture_with_vendor_value(9.0)
    }
    fn fixture_with_vendor_value(value: f64) -> (EngineService, tempfile::TempDir, RtProcessor) {
        let dir = tempfile::tempdir().unwrap();
        let meta = ProjectMeta::new(
            float_persist::SCHEMA_VERSION,
            ProjectId::from_uuid(uuid::Uuid::new_v4()),
            48000,
            float_core::TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap();
        let effects = [(10, "dev.floatdaw.self-eq"), (11, "dev.floatdaw.self-comp")]
            .into_iter()
            .map(|(n, id)| {
                let mut effect = EffectInstance::new(
                    iid(n),
                    PluginId {
                        backend: PluginBackendKind::Clap,
                        id: id.into(),
                    },
                    format!("slot-{n}"),
                    0,
                );
                if n == 10 {
                    effect.set_param("low_gain_db".into(), -3.0);
                    effect.set_param("mid_gain_db".into(), -2.0);
                }
                effect
            })
            .collect();
        let track = Track::from_parts(
            tid(1),
            TrackKind::Audio,
            "CLAP",
            vec![],
            effects,
            vec![],
            TrackMixState::default(),
        );
        let project = Project::new(
            meta,
            vec![track, Track::new(tid(2), TrackKind::Audio, "Other")],
            MixerState::default(),
            vec![],
        )
        .unwrap();
        let mut service = EngineService::new_with_project_dir(
            CommandBus::new(project),
            PlaybackMedia::new(),
            64,
            dir.path(),
        )
        .unwrap();
        assert!(
            service
                .runtime
                .capture_external_plugin_states(service.project())
                .states
                .iter()
                .any(|(id, _)| *id == iid(10)),
            "build float-self-clap before this regression; no degraded false pass"
        );
        let mut rt = service.take_rt_processor().unwrap();
        service
            .runtime
            .event_sender()
            .send(
                1,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance: iid(10),
                        parameter: crate::event::RtPluginParameter::ClapParamId(0),
                        value,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
        service.transport().play();
        rt.process(&mut [0.0; 128]);
        service.transport().stop();
        rt.process(&mut [0.0; 128]);
        (service, dir, rt)
    }
    fn states(service: &EngineService) -> HashMap<InstanceId, Vec<u8>> {
        service
            .runtime
            .capture_external_plugin_states(service.project())
            .states
            .into_iter()
            .collect()
    }
    fn context() -> ApplyContext {
        service_user_context(
            1,
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64),
        )
        .with_confirmation(true)
    }
    fn check_rebuild(command: Command) {
        let (mut service, dir, rt) = fixture();
        let live = states(&service);
        assert!(!live[&iid(10)].is_empty());
        service
            .apply_batch(Batch::new("Rebuild", vec![command]), context())
            .unwrap();
        assert_eq!(
            states(&service)[&iid(10)],
            live[&iid(10)],
            "graph rebuild must retain uncaptured live vendor state"
        );
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
        service.undo(&policy, true).unwrap();
        assert_eq!(states(&service)[&iid(10)], live[&iid(10)]);
        service.redo(&policy, true).unwrap();
        assert_eq!(states(&service)[&iid(10)], live[&iid(10)]);
        service.save_project(dir.path(), "regression").unwrap();
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        drop(rt);
        service.shutdown().unwrap();
        let graph = GraphCompiler::with_project_dir(dir.path())
            .compile(loaded.project(), &PlaybackMedia::new(), 100)
            .unwrap();
        let restored: HashMap<_, _> = graph
            .capture_external_plugin_states()
            .states
            .into_iter()
            .collect();
        assert_eq!(restored[&iid(10)], live[&iid(10)]);
    }
    fn param(instance: InstanceId, name: &str, value: f64) -> Command {
        Command::SetEffectParam(float_core::SetEffectParam {
            instance,
            param_id: name.into(),
            value,
        })
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_disabled_clap_parameter_remains_editable_while_playing() {
        let (mut service, _dir, mut rt) = fixture();
        service
            .apply_batch(
                Batch::new(
                    "Disable",
                    vec![Command::SetEffectEnabled(float_core::SetEffectEnabled {
                        instance: iid(11),
                        enabled: false,
                    })],
                ),
                context(),
            )
            .unwrap();
        let live = states(&service);
        let generation = service.snapshot().graph_generation();
        service.transport().play();
        service
            .apply_batch(
                Batch::new("Parked knob", vec![param(iid(11), "threshold_db", -18.0)]),
                context(),
            )
            .unwrap();
        assert_eq!(service.snapshot().graph_generation(), generation);
        assert_eq!(
            service.project().tracks()[0].chain()[1].params()["threshold_db"],
            -18.0
        );
        rt.process(&mut [0.0; 128]);
        service.transport().stop();
        rt.process(&mut [0.0; 128]);
        assert_eq!(states(&service)[&iid(10)], live[&iid(10)]);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_builtin_bypass_stays_realtime_with_live_clap_and_mixed_knob() {
        let (mut service, _dir, mut rt) = fixture();
        service
            .apply_batch(
                Batch::new(
                    "Builtin",
                    vec![Command::InsertEffect(float_core::InsertEffect {
                        track: tid(2),
                        instance: iid(20),
                        plugin_id: "builtin:float.eq".into(),
                        at: 0,
                    })],
                ),
                context(),
            )
            .unwrap();
        let before = states(&service);
        let generation = service.snapshot().graph_generation();
        service.transport().play();
        service
            .apply_batch(
                Batch::new(
                    "Realtime bypass and knob",
                    vec![
                        Command::SetEffectEnabled(float_core::SetEffectEnabled {
                            instance: iid(20),
                            enabled: false,
                        }),
                        param(iid(11), "threshold_db", -18.0),
                        Command::SetTrackParam(float_core::SetTrackParam {
                            track: tid(2),
                            value: float_core::TrackParam::Volume(
                                float_core::Db::new(-6.0).unwrap(),
                            ),
                        }),
                    ],
                ),
                context(),
            )
            .unwrap();
        assert_eq!(service.snapshot().graph_generation(), generation);
        assert!(!service.project().tracks()[1].chain()[0].enabled());
        rt.process(&mut [0.0; 128]);
        service.transport().stop();
        rt.process(&mut [0.0; 128]);
        assert_eq!(states(&service)[&iid(10)], before[&iid(10)]);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_oversized_parameter_batch_actually_rebuilds_and_keeps_other_state() {
        let (mut service, _dir, rt) = fixture();
        let live = states(&service);
        let generation = service.snapshot().graph_generation();
        let commands = (0..65)
            .map(|_| param(iid(11), "threshold_db", -18.0))
            .collect();
        let ctx = service_user_context(
            1,
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 512),
        )
        .with_confirmation(true);
        service
            .apply_batch(Batch::new("FIFO fallback", commands), ctx)
            .unwrap();
        assert!(service.snapshot().graph_generation() > generation);
        let after = states(&service);
        assert_eq!(after[&iid(10)], live[&iid(10)]);
        let comp: serde_json::Value = serde_json::from_slice(&after[&iid(11)]).unwrap();
        assert_eq!(comp["threshold_db"], -18.0);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_playing_bypass_and_denied_knob_have_no_partial_effects() {
        let (mut service, _dir, mut rt) = fixture();
        let live = states(&service);
        let before = service.project().clone();
        let revision = service.revision();
        assert!(service.transport().play());
        let denied = service_user_context(
            1,
            CommandPolicy::for_level(PermissionLevel::ProposeOnly, 64),
        );
        assert!(matches!(
            service.apply_batch(
                Batch::new("Denied", vec![param(iid(11), "threshold_db", -24.0)]),
                denied
            ),
            Err(EngineServiceError::Command(CommandError::ExecuteNotAllowed))
        ));
        assert!(matches!(
            service.apply_batch(
                Batch::new(
                    "Mixed bypass",
                    vec![
                        param(iid(11), "threshold_db", -24.0),
                        Command::SetEffectEnabled(float_core::SetEffectEnabled {
                            instance: iid(11),
                            enabled: false
                        }),
                    ]
                ),
                context()
            ),
            Err(EngineServiceError::PluginStateCaptureRequired)
        ));
        assert_eq!(service.project(), &before);
        assert_eq!(service.revision(), revision);
        assert!(service.bus.history().is_empty());
        rt.process(&mut [0.0; 128]);
        service.transport().stop();
        rt.process(&mut [0.0; 128]);
        assert_eq!(states(&service), live);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_full_queue_rejects_whole_knob_batch_then_accepts_after_drain() {
        let (mut service, _dir, mut rt) = fixture();
        let live = states(&service);
        let before = service.project().clone();
        let revision = service.revision();
        while service.runtime.event_sender().available_slots() > 0 {
            service
                .runtime
                .event_sender()
                .send(
                    1,
                    BlockEvent {
                        sample_offset: 0,
                        event: RtEvent::SetPluginParam {
                            instance: iid(10),
                            parameter: RtPluginParameter::ClapParamId(0),
                            value: 9.0,
                            write: AutomationWrite::Commit,
                        },
                    },
                )
                .unwrap();
        }
        let batch = || {
            Batch::new(
                "Two knobs",
                vec![
                    param(iid(11), "threshold_db", -24.0),
                    param(iid(11), "ratio", 4.0),
                ],
            )
        };
        assert!(matches!(
            service.apply_batch(batch(), context()),
            Err(EngineServiceError::PluginStateCaptureRequired)
        ));
        assert_eq!(service.project(), &before);
        assert_eq!(service.revision(), revision);
        rt.process(&mut [0.0; 128]);
        assert_eq!(states(&service), live);
        service.apply_batch(batch(), context()).unwrap();
        rt.process(&mut [0.0; 128]);
        let after = states(&service);
        assert_eq!(after[&iid(10)], live[&iid(10)]);
        let comp: serde_json::Value = serde_json::from_slice(&after[&iid(11)]).unwrap();
        assert_eq!(comp["threshold_db"], -24.0);
        assert_eq!(comp["ratio"], 4.0);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_playing_clap_parameter_reaches_processor_without_rebuild() {
        let (mut service, _dir, mut rt) = fixture();
        let before = states(&service);
        let generation = service.snapshot().graph_generation();
        let revision = service.revision();
        assert!(service.transport().play());
        service
            .apply_batch(
                Batch::new("Live knob", vec![param(iid(11), "threshold_db", -18.0)]),
                context(),
            )
            .unwrap();
        assert_eq!(service.revision().get(), revision.get() + 1);
        assert_eq!(service.snapshot().graph_generation(), generation);
        rt.process(&mut [0.0; 128]);
        service.transport().stop();
        rt.process(&mut [0.0; 128]);
        let after = states(&service);
        assert_eq!(after[&iid(10)], before[&iid(10)]);
        let comp: serde_json::Value = serde_json::from_slice(&after[&iid(11)]).unwrap();
        assert_eq!(comp["threshold_db"], -18.0);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_mixed_playing_and_stopped_clap_parameters_keep_live_state() {
        let (mut service, _dir, mut rt) = fixture();
        let before = states(&service);
        let generation = service.snapshot().graph_generation();
        for playing in [true, false] {
            if playing {
                assert!(service.transport().play());
            }
            service
                .apply_batch(
                    Batch::new(
                        "Mixed knobs",
                        vec![
                            param(iid(11), "threshold_db", if playing { -18.0 } else { -24.0 }),
                            Command::RenameTrack(float_core::RenameTrack {
                                track: tid(2),
                                name: "Renamed".into(),
                            }),
                        ],
                    ),
                    context(),
                )
                .unwrap();
            assert_eq!(service.snapshot().graph_generation(), generation);
            rt.process(&mut [0.0; 128]);
            service.transport().stop();
            rt.process(&mut [0.0; 128]);
            assert_eq!(states(&service)[&iid(10)], before[&iid(10)]);
            let after: serde_json::Value =
                serde_json::from_slice(&states(&service)[&iid(11)]).unwrap();
            assert_eq!(after["threshold_db"], if playing { -18.0 } else { -24.0 });
        }
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn review_pending_queue_blocks_capture_without_partial_commit() {
        let (mut service, _dir, mut rt) = fixture();
        service
            .apply_batch(
                Batch::new("Pending knob", vec![param(iid(11), "threshold_db", -18.0)]),
                context(),
            )
            .unwrap();
        let before = service.project().clone();
        let revision = service.revision();
        let generation = service.snapshot().graph_generation();
        let bypass = || {
            Batch::new(
                "Bypass",
                vec![Command::SetEffectEnabled(float_core::SetEffectEnabled {
                    instance: iid(11),
                    enabled: false,
                })],
            )
        };
        assert!(matches!(
            service.apply_batch(bypass(), context()),
            Err(EngineServiceError::PluginStateCaptureRequired)
        ));
        assert_eq!(service.project(), &before);
        assert_eq!(service.revision(), revision);
        assert_eq!(service.snapshot().graph_generation(), generation);
        rt.process(&mut [0.0; 128]);
        let fresh = states(&service);
        service.apply_batch(bypass(), context()).unwrap();
        assert_eq!(states(&service)[&iid(10)], fresh[&iid(10)]);
        service
            .apply_batch(
                Batch::new(
                    "Enable and knob",
                    vec![
                        Command::SetEffectEnabled(float_core::SetEffectEnabled {
                            instance: iid(11),
                            enabled: true,
                        }),
                        param(iid(11), "threshold_db", -24.0),
                    ],
                ),
                context(),
            )
            .unwrap();
        assert_eq!(states(&service)[&iid(10)], fresh[&iid(10)]);
        let after: serde_json::Value = serde_json::from_slice(&states(&service)[&iid(11)]).unwrap();
        assert_eq!(after["threshold_db"], -24.0);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn mere_reorder_preserves_fresh_live_clap_state_undo_redo_save_load() {
        check_rebuild(Command::ReorderPluginChain(
            float_core::ReorderPluginChain {
                track: tid(1),
                instances: vec![iid(11), iid(10)],
            },
        ));
    }
    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn unrelated_plugin_insert_preserves_fresh_live_clap_state_undo_redo_save_load() {
        check_rebuild(Command::InsertEffect(float_core::InsertEffect {
            track: tid(2),
            instance: iid(20),
            plugin_id: "builtin:float.eq".into(),
            at: 0,
        }));
    }
    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn duplicate_selection_preserves_live_state_history_and_save_load() {
        let (mut service, dir, mut rt) = fixture();
        let before = states(&service);
        let revision = service.revision();
        let command = Command::DuplicateTracks(float_core::DuplicateTracks {
            include_clips: false,
            tracks: vec![tid(1), tid(2)],
            seed: uuid::Uuid::new_v4(),
        });
        service
            .apply_batch_at_revision(
                Batch::new("Duplicate selection", vec![command]),
                revision,
                context(),
            )
            .unwrap();
        assert_eq!(service.bus.history().len(), 1);
        assert_eq!(service.project().tracks().len(), 4);
        let copy = service.project().tracks()[1].clone();
        let copy_id = copy.chain()[0].id();
        assert_ne!(copy_id, iid(10));
        assert_eq!(states(&service)[&copy_id], before[&iid(10)]);
        assert_eq!(states(&service)[&iid(10)], before[&iid(10)]);
        assert_eq!(
            copy.chain()[0].params(),
            service.project().tracks()[0].chain()[0].params()
        );
        // Mutating the original runtime after duplication must not touch its copy.
        service
            .runtime
            .event_sender()
            .send(
                1,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance: iid(10),
                        parameter: crate::event::RtPluginParameter::ClapParamId(0),
                        value: 12.0,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
        service.transport().play();
        rt.process(&mut [0.0; 128]);
        service.transport().stop();
        rt.process(&mut [0.0; 128]);
        let edited_original = states(&service)[&iid(10)].clone();
        assert_ne!(edited_original, before[&iid(10)]);
        assert_eq!(states(&service)[&copy_id], before[&iid(10)]);
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
        service.undo(&policy, true).unwrap();
        assert_eq!(service.project().tracks().len(), 2);
        assert_eq!(states(&service)[&iid(10)], edited_original);
        service.redo(&policy, true).unwrap();
        assert_eq!(service.project().tracks()[1].id(), copy.id());
        assert_eq!(states(&service)[&copy_id], before[&iid(10)]);
        service.save_project(dir.path(), "duplicate-test").unwrap();
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        assert_eq!(loaded.project(), service.project());
        drop(rt);
        service.shutdown().unwrap();
        let graph = GraphCompiler::with_project_dir(dir.path())
            .compile(loaded.project(), &PlaybackMedia::new(), 100)
            .unwrap();
        let restored: HashMap<_, _> = graph
            .capture_external_plugin_states()
            .states
            .into_iter()
            .collect();
        assert_eq!(restored[&copy_id], before[&iid(10)]);
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn stale_invalid_denied_and_busy_duplication_leave_live_project_history_unchanged() {
        let (mut service, _dir, rt) = fixture();
        let before = service.project().clone();
        let revision = service.revision();
        let batch = |tracks| {
            Batch::new(
                "Duplicate",
                vec![Command::DuplicateTracks(float_core::DuplicateTracks {
                    include_clips: false,
                    tracks,
                    seed: uuid::Uuid::new_v4(),
                })],
            )
        };
        assert!(
            service
                .apply_batch_at_revision(
                    batch(vec![tid(1)]),
                    ProjectRevision::new(revision.get() + 1),
                    context()
                )
                .is_err()
        );
        for tracks in [vec![tid(1), tid(999)], vec![tid(1), tid(1)], vec![]] {
            assert!(service.apply_batch(batch(tracks), context()).is_err());
            assert_eq!(service.project(), &before);
            assert_eq!(service.revision(), revision);
            assert!(service.bus.history().is_empty());
        }
        let denied =
            service_user_context(1, CommandPolicy::for_level(PermissionLevel::ReadOnly, 64));
        assert!(service.apply_batch(batch(vec![tid(1)]), denied).is_err());
        service.transport().play();
        let propose_only = service_user_context(
            1,
            CommandPolicy::for_level(PermissionLevel::ProposeOnly, 64),
        );
        assert!(
            matches!(
                service.apply_batch(batch(vec![tid(1)]), propose_only),
                Err(EngineServiceError::Command(CommandError::ExecuteNotAllowed))
            ),
            "execute permission must be checked before capture admission"
        );
        assert!(matches!(
            service.apply_batch(batch(vec![tid(1)]), context()),
            Err(EngineServiceError::PluginStateCaptureRequired)
        ));
        service.transport().stop();
        assert_eq!(service.project(), &before);
        assert_eq!(service.revision(), revision);
        assert!(service.bus.history().is_empty());
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn undo_unrelated_edit_preserves_later_uncaptured_live_state() {
        let (mut service, _dir, mut rt) = fixture();
        service
            .apply_batch(
                Batch::new(
                    "Add unrelated track",
                    vec![Command::AddTrack(float_core::AddTrack {
                        id: tid(3),
                        kind: TrackKind::Audio,
                        name: "New".into(),
                    })],
                ),
                context(),
            )
            .unwrap();
        service
            .runtime
            .event_sender()
            .send(
                1,
                BlockEvent {
                    sample_offset: 0,
                    event: RtEvent::SetPluginParam {
                        instance: iid(10),
                        parameter: crate::event::RtPluginParameter::ClapParamId(0),
                        value: 12.0,
                        write: AutomationWrite::Commit,
                    },
                },
            )
            .unwrap();
        service.transport().play();
        rt.process(&mut [0.0; 128]);
        service.transport().stop();
        rt.process(&mut [0.0; 128]);
        let live = states(&service);
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
        service.undo(&policy, true).unwrap();
        assert_eq!(
            states(&service)[&iid(10)],
            live[&iid(10)],
            "Undo must capture state edited after the original command"
        );
        service.redo(&policy, true).unwrap();
        assert_eq!(states(&service)[&iid(10)], live[&iid(10)]);
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn replacing_plugin_type_never_loads_old_vendor_blob_even_with_same_instance_uuid() {
        let (mut service, dir, rt) = fixture();
        service.save_project(dir.path(), "old-type").unwrap();
        let original = service.project().tracks()[0].clone();
        let same_instance =
            InstanceId::from_uuid(uuid::Uuid::from_u128(tid(1).as_uuid().as_u128() ^ 1));
        let mut json = serde_json::to_value(&original.chain()[0]).unwrap();
        json["id"] = serde_json::to_value(same_instance).unwrap();
        let effect: EffectInstance = serde_json::from_value(json).unwrap();
        let track = Track::from_parts(
            tid(1),
            TrackKind::Audio,
            "Old type",
            vec![],
            vec![effect],
            vec![],
            TrackMixState::default(),
        );
        let project = Project::new(
            service.project().meta().clone(),
            vec![track],
            MixerState::default(),
            vec![],
        )
        .unwrap();
        drop(rt);
        service.shutdown().unwrap();
        let mut service = EngineService::new_with_project_dir(
            CommandBus::new(project),
            PlaybackMedia::new(),
            64,
            dir.path(),
        )
        .unwrap();
        service
            .apply_batch(
                Batch::new(
                    "Replace with compressor",
                    vec![Command::ReplacePluginChain(
                        float_core::ReplacePluginChain {
                            track: tid(1),
                            plugin_ids: vec!["clap:dev.floatdaw.self-comp".into()],
                        },
                    )],
                ),
                context(),
            )
            .unwrap();
        let new = &service.project().tracks()[0].chain()[0];
        assert_eq!(new.id(), same_instance);
        assert!(new.state_ref().is_none());
        assert!(new.params().is_empty());
        assert!(new.enabled());
        let live = states(&service);
        let json: serde_json::Value = serde_json::from_slice(&live[&same_instance]).unwrap();
        assert!(json.get("threshold_db").is_some());
        assert!(json.get("low_gain_db").is_none());
        let policy =
            CommandPolicy::for_level(PermissionLevel::ExecuteDestructiveRequiresConfirm, 64);
        service.undo(&policy, true).unwrap();
        let restored: serde_json::Value =
            serde_json::from_slice(&states(&service)[&same_instance]).unwrap();
        assert_eq!(restored["low_gain_db"], 9.0);
        service.redo(&policy, true).unwrap();
        let redone: serde_json::Value =
            serde_json::from_slice(&states(&service)[&same_instance]).unwrap();
        assert!(redone.get("threshold_db").is_some());
        assert!(redone.get("low_gain_db").is_none());
        service.save_project(dir.path(), "new-type").unwrap();
        let loaded = float_persist::load_project(dir.path())
            .into_loaded()
            .unwrap();
        assert_eq!(loaded.project(), service.project());
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn unrelated_plugin_retry_preserves_fresh_live_clap_state() {
        let (mut service, _dir, rt) = fixture();
        let before = states(&service);
        service.reinstantiate_plugin(Some(iid(999))).unwrap();
        assert_eq!(states(&service)[&iid(10)], before[&iid(10)]);
        let revision = service.revision();
        service.reinstantiate_plugins().unwrap();
        assert_eq!(
            service.revision(),
            revision,
            "unchanged capture must not advance project revision"
        );
        drop(rt);
        service.shutdown().unwrap();
    }
    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn graph_compile_failure_rolls_back_capture_and_entire_edit() {
        let (mut service, _dir, rt) = fixture();
        let before = service.project().clone();
        let revision = service.revision();
        let live = states(&service);
        let media = MediaId::from_uuid(uuid::Uuid::new_v4());
        let batch = Batch::new(
            "Missing playback media",
            vec![
                Command::DuplicateTracks(float_core::DuplicateTracks {
                    include_clips: false,
                    tracks: vec![tid(1), tid(2)],
                    seed: uuid::Uuid::new_v4(),
                }),
                Command::AddMediaAsset(float_core::AddMediaAsset {
                    asset: float_core::MediaAsset::new(
                        media,
                        None,
                        "media/proxy/missing.wav",
                        "fixture-media",
                        float_core::MediaStorageMode::ProxyOnlyRecovered,
                    ),
                }),
                Command::AddClip(float_core::AddClip {
                    track: tid(2),
                    clip: float_core::ClipId::from_uuid(uuid::Uuid::new_v4()),
                    placement: float_core::ClipPlacement::Absolute {
                        start: float_core::SampleTime::ZERO,
                    },
                    extent: float_core::ClipExtent::Samples { len: 128 },
                    content: float_core::ClipContent::Audio(
                        float_core::AudioClipContent::new(
                            media,
                            float_core::SampleTime::ZERO,
                            128,
                            float_core::StretchMode::None,
                        )
                        .unwrap(),
                    ),
                }),
            ],
        );
        assert!(service.apply_batch(batch, context()).is_err());
        assert_eq!(service.project(), &before);
        assert_eq!(service.revision(), revision);
        assert!(service.bus.history().is_empty());
        assert_eq!(states(&service)[&iid(10)], live[&iid(10)]);
        assert!(service.transport().play());
        service.transport().stop();
        drop(rt);
        service.shutdown().unwrap();
    }
    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn buffer_configuration_graph_rebuild_preserves_uncaptured_live_state() {
        let (mut service, _dir, rt) = fixture();
        let before = states(&service);
        let frames = if service.compiler.max_block_frames() == 128 {
            256
        } else {
            128
        };
        service.set_plugin_block_frames(frames).unwrap();
        assert_eq!(
            states(&service)[&iid(10)],
            before[&iid(10)],
            "buffer configuration must retain live state"
        );
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn sample_rate_graph_rebuild_preserves_uncaptured_vendor_state() {
        let (mut service, _dir, rt) = fixture();
        let before = states(&service);
        service.update_sample_rate(44100).unwrap();
        assert_eq!(
            states(&service)[&iid(10)],
            before[&iid(10)],
            "sample rate conversion must retain vendor state"
        );
        drop(rt);
        service.shutdown().unwrap();
    }

    #[test]
    #[ignore = "requires cargo build -p float-self-clap; run plugin_state_transaction_tests with --ignored"]
    fn targeted_parameter_rebuild_keeps_other_live_clap_state() {
        let (mut service, _dir, rt) = fixture();
        let before = states(&service);
        service
            .rebuild_foreign_parameter_targets(&[iid(999)])
            .unwrap();
        assert_eq!(states(&service)[&iid(10)], before[&iid(10)]);
        drop(rt);
        service.shutdown().unwrap();
    }
}

#[cfg(test)]
mod track_duplication_degrade_tests {
    use super::*;
    use float_core::{
        EffectInstance, MixerState, PluginId, ProjectId, ProjectMeta, TimeSignature, Track,
        TrackKind, TrackMixState,
    };

    #[test]
    fn unavailable_plugin_duplication_keeps_last_blob_params_and_enabled() {
        let dir = tempfile::tempdir().unwrap();
        let state =
            float_persist::store_plugin_state(dir.path(), b"last-known-vendor-state").unwrap();
        let instance = InstanceId::from_uuid(uuid::Uuid::new_v4());
        let track = TrackId::from_uuid(uuid::Uuid::new_v4());
        let plugin = PluginId {
            backend: PluginBackendKind::Vst3,
            id: "not-installed-duplicate-degrade-fixture".into(),
        };
        let effect:EffectInstance=serde_json::from_value(serde_json::json!({"id":instance,"plugin_id":plugin,"stable_slot_id":"last-known-slot","state_ref":state,"params":{"vst3:0":0.75},"enabled":false})).unwrap();
        let project = Project::new(
            ProjectMeta::new(
                float_persist::SCHEMA_VERSION,
                ProjectId::from_uuid(uuid::Uuid::new_v4()),
                48000,
                float_core::TempoMap::constant(48000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![Track::from_parts(
                track,
                TrackKind::Audio,
                "Unavailable",
                vec![],
                vec![effect],
                vec![],
                TrackMixState::default(),
            )],
            MixerState::default(),
            vec![],
        )
        .unwrap();
        let mut service = EngineService::new_with_project_dir(
            CommandBus::new(project),
            PlaybackMedia::new(),
            64,
            dir.path(),
        )
        .unwrap();
        service
            .apply_batch(
                Batch::new(
                    "Copy unavailable",
                    vec![Command::DuplicateTracks(float_core::DuplicateTracks {
                        include_clips: false,
                        tracks: vec![track],
                        seed: uuid::Uuid::new_v4(),
                    })],
                ),
                service_user_context(
                    1,
                    CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 64),
                ),
            )
            .unwrap();
        let tracks = service.project().tracks();
        let original = &tracks[0].chain()[0];
        let copied = &tracks[1].chain()[0];
        assert_ne!(original.id(), copied.id());
        assert_eq!(copied.state_ref(), Some(&state));
        assert_eq!(copied.params(), original.params());
        assert!(!copied.enabled());
        assert!(
            service
                .snapshot()
                .plugin_health()
                .iter()
                .any(
                    |entry| entry.reason.as_deref() == Some("plugin_unavailable")
                        || entry.reason.as_deref() == Some("plugin_instantiate_failed")
                )
        );
        let saved = service.save_project(dir.path(), "degrade").unwrap();
        assert!(saved.plugin_state_capture_incomplete);
        assert_eq!(
            float_persist::load_plugin_state(dir.path(), &state).unwrap(),
            b"last-known-vendor-state"
        );
        service.shutdown().unwrap();
    }
}

#[cfg(all(test, feature = "test-clap-lifecycle"))]
#[path = "a1_service_error_contract_tests.rs"]
mod a1_service_error_contract_tests;

#[cfg(test)]
#[path = "capture_control_acceptance_tests.rs"]
mod capture_control_acceptance_tests;

#[cfg(all(test, feature = "test-clap-lifecycle"))]
#[path = "service/inline_clap_capture_gap_tests.rs"]
pub(crate) mod inline_clap_capture_gap_tests;

#[cfg(all(test, target_os = "macos"))]
#[path = "service/f2_selected_output_tests.rs"]
mod f2_selected_output_tests;

#[cfg(test)]
mod m1_semantic_service_tests;

#[cfg(test)]
mod m1_self_clap_tests;

#[cfg(test)]
mod m1_multi_profile_guard_tests;

#[cfg(test)]
mod m1_track_pan_tests;

#[cfg(test)]
mod m1_bus_fader_tests;

#[cfg(test)]
mod m1_bus_pan_tests;

#[cfg(test)]
mod m1_bus_pan_history_tests;

#[cfg(test)]
mod m1_bus_pan_rejection_tests;

#[cfg(test)]
mod m1_bus_fader_history_tests;

#[cfg(test)]
mod m1_bus_fader_rejection_tests;

#[cfg(test)]
mod m1_track_pan_history_tests;

#[cfg(test)]
mod m1_track_pan_rejection_tests;

#[cfg(test)]
mod m1_compressor_makeup_tests;

#[cfg(test)]
mod m1_compressor_makeup_history_tests;

#[cfg(test)]
mod m1_compressor_makeup_rejection_tests;
