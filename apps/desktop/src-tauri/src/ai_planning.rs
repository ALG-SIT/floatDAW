//! Route-scoped, application-owned AI plan schemas and deterministic compilers.

use crate::facade::DesktopStateView;
use float_core::{Batch, ClipId, MediaId, TrackId, TrackParam};
use float_tools::ParameterMetadata;
#[cfg(test)]
use float_tools::ProposalResult;
use std::collections::HashMap;
use uuid::Uuid;

#[derive(serde::Serialize)]
pub struct ChatAiResult {
    /// Provider response.
    pub response: crate::ai_provider::AiResponse,
    pub draft_id: Option<uuid::Uuid>,
    pub base_revision: Option<u64>,
    /// Secret-free route provenance and context flags for diagnostics.
    pub route: crate::jev_router::RoutePlan,
    /// Outcome of the requested proposal path, kept separate from assistant text.
    pub proposal_status: ProposalStatus,
    /// Controlled, secret-free validation issues from the last failed plan attempt.
    pub validation_errors: Vec<AiValidationIssue>,
    /// Last untrusted model plan retained for the UI when no Draft could be built.
    pub repairable_plan: Option<serde_json::Value>,
    /// Number of bounded model repair attempts made for this request.
    pub repair_attempts: u8,
    /// Deterministic musical checks for a MIDI or song proposal.
    pub music_validation: Option<MusicValidationSummary>,
    /// Intermediate artifacts retained while a song plan is generated in stages.
    pub plan_artifacts: Vec<AiPlanArtifact>,
    /// UTF-8 bytes of the project/measurement context sent to the provider.
    pub context_bytes: usize,
    /// Serialized route-specific schema bytes, absent for conversational routes.
    pub schema_bytes: Option<usize>,
}

/// Result state for an AI proposal without discarding the assistant's explanation.
#[derive(Clone, Copy, Debug, Default, serde::Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    /// The route was conversational and no project proposal was requested.
    #[default]
    NotRequested,
    /// A validated proposal was stored as a Draft.
    Ready,
    /// The plan failed validation and remains available for user review or retry.
    NeedsRepair,
}

/// One deterministic validation finding, suitable for a bounded model repair prompt.
#[derive(Clone, Debug, serde::Serialize, PartialEq, Eq)]
pub struct AiValidationIssue {
    /// Stable validation category.
    pub code: String,
    /// Human-readable controlled detail with no provider credential or project path.
    pub message: String,
}

/// Deterministic summary of a proposed MIDI part.
#[derive(Clone, Debug, Default, serde::Serialize, PartialEq, Eq)]
pub struct MusicValidationSummary {
    /// Total proposed note count.
    pub note_count: usize,
    /// Lowest MIDI key in the proposal.
    pub min_pitch: Option<u8>,
    /// Highest MIDI key in the proposal.
    pub max_pitch: Option<u8>,
    /// Highest simultaneous note count.
    pub peak_polyphony: usize,
    /// Warnings that do not make a plan invalid.
    pub warnings: Vec<String>,
}

/// One retained intermediate from staged song generation.
#[derive(Clone, Debug, serde::Serialize, PartialEq)]
pub struct AiPlanArtifact {
    /// Stage name such as `song_structure` or `track:counter_synth`.
    pub stage: String,
    /// Whether this intermediate passed its deterministic checks.
    pub status: String,
    /// Untrusted model output retained for explanation, retry, and audit.
    pub content: serde_json::Value,
}

/// Small route-specific planner used for track mixer changes.
#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AiMixPlan {
    label: String,
    changes: Vec<AiMixChange>,
}

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum AiMixChange {
    /// Set one or more mixer controls on an existing track handle.
    SetTrack {
        track_ref: String,
        gain_db: Option<f64>,
        pan: Option<f64>,
        mute: Option<bool>,
        solo: Option<bool>,
    },
    /// Set one existing clip's gain by an allowlisted clip handle.
    SetClipGain { clip_ref: String, gain_db: f64 },
}

/// Small route-specific planner for MIDI-track creation.
#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AiMidiTrackPlan {
    label: String,
    /// Batch-local alias chosen by the model; the server maps it to a fresh TrackId.
    track_ref: String,
    name: String,
    /// One-based first bar in the current project's meter map.
    start_bar: u32,
    /// Number of bars, bounded by the backend before Commands are built.
    bars: u8,
    /// Existing built-in instrument capability handle; omitted selects Float Synth.
    instrument_ref: Option<String>,
    /// Optional explicit range and key constraints for deterministic checks.
    min_pitch: Option<u8>,
    max_pitch: Option<u8>,
    scale_pitch_classes: Option<Vec<u8>>,
    max_polyphony: Option<u8>,
    notes: Vec<AiPlannedNote>,
}

/// One MIDI note in quarter-note units relative to its clip.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AiPlannedNote {
    pub(crate) start_beats: f64,
    pub(crate) length_beats: f64,
    pub(crate) pitch: u8,
    pub(crate) velocity: u8,
}

/// Stage one of a song request: machine-readable sections, harmony and track roles.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AiSongStructurePlan {
    pub(crate) title: String,
    pub(crate) bars: u8,
    pub(crate) sections: Vec<AiSongSection>,
    pub(crate) tracks: Vec<AiSongTrackRole>,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AiSongSection {
    name: String,
    start_bar: u8,
    bars: u8,
    harmony: String,
    density: String,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AiSongTrackRole {
    pub(crate) track_ref: String,
    pub(crate) name: String,
    pub(crate) role: String,
    pub(crate) min_pitch: u8,
    pub(crate) max_pitch: u8,
}

/// Stage two of a song request: notes for one track, tied to the selected section map.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct AiSongPartPlan {
    pub(crate) notes: Vec<AiPlannedNote>,
    pub(crate) scale_pitch_classes: Option<Vec<u8>>,
    pub(crate) max_polyphony: Option<u8>,
}

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AiEffectPlan {
    label: String,
    actions: Vec<AiEffectAction>,
}

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
enum AiEffectAction {
    /// Insert an allowlisted effect and assign it a model-local alias.
    Insert {
        track_ref: String,
        plugin_ref: String,
        effect_ref: String,
        at: usize,
    },
    /// Set a parameter whose exact identifier/range is supplied by the backend.
    SetParameter {
        effect_ref: String,
        parameter_ref: String,
        value: f64,
    },
    /// Bypass or enable an existing effect instance.
    SetEnabled { effect_ref: String, enabled: bool },
}

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AiAudioClipPlan {
    label: String,
    clips: Vec<AiAudioClipRequest>,
}

#[derive(Clone, Debug, serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct AiAudioClipRequest {
    track_ref: String,
    media_ref: String,
    start_sample: u64,
    source_start_sample: u64,
    length_samples: u64,
}

/// Target kind for a compact app-owned plan schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AiPlanKind {
    Mix,
    MidiTrack,
    Effect,
    AudioClip,
    SongStructure,
    SongPart,
}

/// The smallest context and schema contract needed for one request.
///
/// Routing decides whether a request may use project state or propose a
/// change. This plan decides which *kind* of project data and high-level
/// schema is appropriate after that decision. Keeping the two decisions
/// separate prevents a generic placement word from selecting the audio-clip
/// schema for an ordinary mixer edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ContextPlan {
    pub(crate) plan_kind: AiPlanKind,
    pub(crate) include_project_summary: bool,
    pub(crate) include_selection_detail: bool,
    pub(crate) include_timeline_structure: bool,
    pub(crate) include_plugin_catalog: bool,
    pub(crate) command_schema: bool,
}

/// A high-confidence numeric mixer edit that does not need generative planning.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DeterministicMixPlan {
    pub(crate) explanation: String,
    pub(crate) value: serde_json::Value,
}

impl ContextPlan {
    pub(crate) fn for_request(prompt: &str, route: &crate::jev_router::RoutePlan) -> Self {
        Self {
            plan_kind: ai_plan_kind_for_prompt(prompt),
            include_project_summary: route.project_summary,
            include_selection_detail: route.selection_detail,
            include_timeline_structure: route.timeline_structure,
            include_plugin_catalog: route.plugin_catalog,
            command_schema: route.allows_proposal(),
        }
    }
}

/// Builds the narrow deterministic form of an explicit relative gain request.
///
/// This intentionally handles only a measured dB delta and an unambiguous target:
/// an explicit selected track, the sole track, or the loudest track by stored gain.
/// Everything else stays on the typed model-planner path.
pub(crate) fn deterministic_mix_plan(
    prompt: &str,
    project: &DesktopStateView,
    scope_track_id: Option<&str>,
) -> Option<DeterministicMixPlan> {
    let normalized = prompt.to_lowercase();
    if !["gain", "volume", "ゲイン", "音量"]
        .iter()
        .any(|term| normalized.contains(term))
        || ["pan", "mute", "solo", "パン", "ミュート", "ソロ"]
            .iter()
            .any(|term| normalized.contains(term))
    {
        return None;
    }
    let delta = relative_gain_delta(&normalized)?;
    let amount = delta.abs();

    let target_index = if let Some(scope) = scope_track_id {
        project
            .tracks
            .iter()
            .position(|track| track.track_id.as_uuid().to_string() == scope)?
    } else if [
        "loudest",
        "highest gain",
        "most loud",
        "最も音量の大き",
        "一番音量の大き",
        "最もゲインの大き",
    ]
    .iter()
    .any(|term| normalized.contains(term))
    {
        loudest_index(project.tracks.iter().map(|track| track.gain_db.get()))?
    } else if project.tracks.len() == 1 {
        0
    } else {
        return None;
    };
    let track = project.tracks.get(target_index)?;
    let next_gain = track.gain_db.get() + delta;
    if float_core::Db::new(next_gain).is_err() {
        return None;
    }
    let direction = if delta.is_sign_negative() {
        "下げる"
    } else {
        "上げる"
    };
    Some(DeterministicMixPlan {
        explanation: format!(
            "明確な数値編集として、トラック「{}」のゲインを {:.1} dB {}Draftを作成しました。最大値が同率の場合はプロジェクト順を使います。",
            track.name, amount, direction
        ),
        value: serde_json::json!({
            "label": format!("Adjust {} gain", track.name),
            "changes": [{
                "operation": "set_track",
                "track_ref": format!("track_{}", target_index + 1),
                "gain_db": next_gain,
                "pan": null,
                "mute": null,
                "solo": null
            }]
        }),
    })
}

fn relative_gain_delta(normalized: &str) -> Option<f64> {
    let lower = ["lower", "reduce", "decrease", "turn down", "下げ"]
        .iter()
        .any(|term| normalized.contains(term));
    let raise = ["raise", "increase", "turn up", "上げ"]
        .iter()
        .any(|term| normalized.contains(term));
    if lower == raise {
        return None;
    }
    let db_at = normalized.find("db")?;
    let amount = normalized[..db_at]
        .rsplit(|ch: char| !(ch.is_ascii_digit() || matches!(ch, '.' | '-' | '+')))
        .find(|part| !part.is_empty())?
        .parse::<f64>()
        .ok()?
        .abs();
    if !amount.is_finite() || amount <= 0.0 || amount > 24.0 {
        return None;
    }
    Some(if lower { -amount } else { amount })
}

fn loudest_index(gains: impl Iterator<Item = f64>) -> Option<usize> {
    gains
        .enumerate()
        .max_by(|(left_index, left), (right_index, right)| {
            left.total_cmp(right)
                .then_with(|| right_index.cmp(left_index))
        })
        .map(|(index, _)| index)
}

/// App-owned handles for existing entities and allowed plug-in parameters.
#[derive(Clone, Debug, Default)]
struct AiAllowedHandles {
    tracks: HashMap<String, TrackId>,
    clips: HashMap<String, ClipId>,
    media: HashMap<String, MediaId>,
    media_lengths: HashMap<String, i64>,
    effects: HashMap<String, float_core::InstanceId>,
    effect_plugin_refs: HashMap<String, String>,
    plugins: HashMap<String, String>,
    parameters: HashMap<(String, String), String>,
}

#[derive(Clone, Debug)]
pub(crate) struct AiProjectContext {
    pub(crate) text: String,
    handles: AiAllowedHandles,
}

pub(crate) struct UnregisterGuard<'a> {
    pub(crate) registry: &'a crate::ai_provider::AiRequestRegistry,
    pub(crate) request_id: &'a str,
    pub(crate) generation: u64,
}

impl Drop for UnregisterGuard<'_> {
    fn drop(&mut self) {
        self.registry.unregister(self.request_id, self.generation);
    }
}

#[cfg(test)]
pub(crate) fn finalize_ai_response<F>(
    mut response: crate::ai_provider::AiResponse,
    cancellation_token: &tokio_util::sync::CancellationToken,
    allow_proposal: bool,
    propose: F,
) -> Result<ChatAiResult, String>
where
    F: FnOnce(float_core::Batch) -> Result<ProposalResult, String>,
{
    let mut draft_id = None;
    let mut base_revision = None;

    if !allow_proposal {
        response.proposed_batch = None;
    }

    if let Some(ref batch_value) = response.proposed_batch {
        let mut batch = serde_json::from_value::<float_core::Batch>(batch_value.to_owned())
            .map_err(|error| format!("AI response contained an invalid batch schema: {error}"))?;
        if batch.label.is_empty() {
            batch.label = "AI Proposal".to_string();
        }
        // This is the proposal commit boundary: once this check passes, the
        // synchronous Tool API call either stores the draft or returns an error.
        if cancellation_token.is_cancelled() {
            return Err("AI request was cancelled by user".to_string());
        }
        let proposal = propose(batch)
            .map_err(|error| format!("Failed to propose batch generated by AI: {error}"))?;
        draft_id = Some(proposal.draft_id);
        base_revision = Some(proposal.base_revision);
    }

    Ok(ChatAiResult {
        response,
        draft_id,
        base_revision,
        route: crate::jev_router::RoutePlan::conservative(),
        proposal_status: if allow_proposal {
            if draft_id.is_some() {
                ProposalStatus::Ready
            } else {
                ProposalStatus::NeedsRepair
            }
        } else {
            ProposalStatus::NotRequested
        },
        validation_errors: Vec::new(),
        repairable_plan: None,
        repair_attempts: 0,
        music_validation: None,
        plan_artifacts: Vec::new(),
        context_bytes: 0,
        schema_bytes: None,
    })
}

#[cfg(test)]
pub(crate) fn build_ai_context(
    proj_state: &crate::facade::DesktopStateView,
    scope_track_id: Option<&str>,
    scope_clip_id: Option<&str>,
    route: &crate::jev_router::RoutePlan,
) -> String {
    build_ai_context_with_handles(
        proj_state,
        scope_track_id,
        scope_clip_id,
        route,
        AiPlanKind::Mix,
        &[],
    )
    .text
}

pub(crate) fn build_ai_context_with_handles(
    proj_state: &crate::facade::DesktopStateView,
    scope_track_id: Option<&str>,
    scope_clip_id: Option<&str>,
    route: &crate::jev_router::RoutePlan,
    plan_kind: AiPlanKind,
    parameter_metadata: &[ParameterMetadata],
) -> AiProjectContext {
    let mut context_str = String::new();
    let mut handles = AiAllowedHandles::default();
    context_str.push_str("=== DAW Project Snapshot ===\n");
    if route.project_summary {
        context_str.push_str(&format!("Sample Rate: {} Hz\n", proj_state.sample_rate));
        context_str.push_str(&format!("Tempo: {} BPM\n", proj_state.tempo_bpm));
        context_str.push_str(&format!("Total Tracks: {}\n", proj_state.tracks.len()));
        context_str
            .push_str("Track/clip IDs are opaque server-owned handles; never create UUIDs.\n");
        if scope_track_id.is_none() && scope_clip_id.is_none() {
            context_str.push_str("Selected scope: whole project\n\n");
        }
    }

    if route.selection_detail || route.timeline_structure {
        for (track_index, track) in proj_state.tracks.iter().enumerate() {
            let track_ref = format!("track_{}", track_index + 1);
            let is_target = scope_track_id
                .is_some_and(|id| id == track.track_id.as_uuid().to_string().as_str());
            let has_target_clip = track.clips.iter().any(|clip| {
                scope_clip_id.is_some_and(|id| id == clip.clip_id.as_uuid().to_string().as_str())
            });
            let has_explicit_scope = scope_track_id.is_some() || scope_clip_id.is_some();
            if !route.timeline_structure && has_explicit_scope && !is_target && !has_target_clip {
                continue;
            }
            handles.tracks.insert(track_ref.clone(), track.track_id);
            let target_indicator = if is_target { " [TARGET SCOPE]" } else { "" };
            context_str.push_str(&format!(
            "- Track: ref=\"{}\", name=\"{}\", kind={:?}{} (Gain: {:.1} dB, Pan: {:.2}, Mute: {}, Solo: {})\n",
            track_ref,
            track.name,
            track.kind,
            target_indicator,
            track.gain_db.get(),
            track.pan,
            track.mute,
            track.solo
        ));

            for (idx, fx) in track.effects.iter().enumerate() {
                let effect_ref = format!("fx_{}_{}", track_index + 1, idx + 1);
                handles.effects.insert(effect_ref.clone(), fx.id());
                handles
                    .effect_plugin_refs
                    .insert(effect_ref.clone(), core_plugin_qualified(fx.plugin_id()));
                if matches!(plan_kind, AiPlanKind::Mix | AiPlanKind::Effect) {
                    context_str.push_str(&format!(
                        "  * Effect ref=\"{}\", plugin=\"{}\", enabled={}\n",
                        effect_ref,
                        fx.plugin_id().id,
                        fx.enabled()
                    ));
                    append_effect_parameters(
                        &mut context_str,
                        &mut handles,
                        &effect_ref,
                        fx.id().as_uuid(),
                        fx.params(),
                        parameter_metadata,
                    );
                    if let Some(health) = track
                        .plugin_health
                        .iter()
                        .find(|health| health.instance_id == fx.id().as_uuid().to_string())
                    {
                        context_str.push_str(&format!(
                            "    - runtime_health={:?}, latency_samples={}, latency_clamped={}\n",
                            health.status, health.raw_latency, health.latency_clamped
                        ));
                    }
                } else if plan_kind == AiPlanKind::MidiTrack
                    || plan_kind == AiPlanKind::SongStructure
                    || plan_kind == AiPlanKind::SongPart
                {
                    context_str.push_str(&format!(
                        "  * Effect slot {}: {} (enabled={})\n",
                        idx + 1,
                        fx.plugin_id().id,
                        fx.enabled()
                    ));
                }
            }
            if matches!(plan_kind, AiPlanKind::Mix | AiPlanKind::Effect)
                && !track.automation.is_empty()
            {
                let point_count = track
                    .automation
                    .iter()
                    .map(|lane| lane.points().len())
                    .sum::<usize>();
                context_str.push_str(&format!(
                    "  * Automation: {} lanes, {} points (targets remain server-owned)\n",
                    track.automation.len(),
                    point_count
                ));
            }

            for (clip_index, clip) in track.clips.iter().enumerate() {
                let clip_ref = format!("clip_{}_{}", track_index + 1, clip_index + 1);
                handles.clips.insert(clip_ref.clone(), clip.clip_id);
                let is_clip_target = scope_clip_id
                    .is_some_and(|id| id == clip.clip_id.as_uuid().to_string().as_str());
                let clip_target_indicator = if is_clip_target {
                    " [TARGET CLIP SCOPE]"
                } else {
                    ""
                };
                let (clip_type, detail_str) = match &clip.content {
                    float_core::ClipContent::Audio(audio) => {
                        let detail = if plan_kind == AiPlanKind::AudioClip {
                            let media_ref = media_handle(&mut handles, audio.media_id);
                            handles
                                .media_lengths
                                .entry(media_ref.clone())
                                .and_modify(|length| *length = (*length).max(audio.source_len))
                                .or_insert(audio.source_len);
                            format!("media_ref={media_ref}, source_len={}", audio.source_len)
                        } else {
                            format!("source_len={}", audio.source_len)
                        };
                        ("Audio", detail)
                    }
                    float_core::ClipContent::Midi(midi) => {
                        let summary = if matches!(
                            plan_kind,
                            AiPlanKind::MidiTrack
                                | AiPlanKind::SongStructure
                                | AiPlanKind::SongPart
                        ) {
                            midi_summary(midi, proj_state)
                        } else {
                            format!("Notes: {}", midi.notes.len())
                        };
                        ("MIDI", summary)
                    }
                };
                let placement_str = match &clip.placement {
                    float_core::ClipPlacement::Musical { start } => {
                        format!("Start: {} ticks", start.get())
                    }
                    float_core::ClipPlacement::Absolute { start } => {
                        format!("Start: {} samples", start.get())
                    }
                };
                let extent_str = match &clip.extent {
                    float_core::ClipExtent::Musical { len } => {
                        format!("Length: {} ticks", len.get())
                    }
                    float_core::ClipExtent::Samples { len } => format!("Length: {} samples", len),
                };
                let detail_part = if detail_str.is_empty() {
                    "".to_string()
                } else {
                    format!(", {}", detail_str)
                };
                context_str.push_str(&format!(
                    "  * Clip [{}] ref=\"{}\" ({} / {}{}){}\n",
                    clip_type,
                    clip_ref,
                    placement_str,
                    extent_str,
                    detail_part,
                    clip_target_indicator
                ));
            }
        }
    }

    if matches!(plan_kind, AiPlanKind::Mix | AiPlanKind::Effect) && !proj_state.sends.is_empty() {
        context_str.push_str("\n=== Mixer sends ===\n");
        for send in &proj_state.sends {
            let source_ref = handles
                .tracks
                .iter()
                .find_map(|(reference, id)| (*id == send.source).then_some(reference.as_str()))
                .unwrap_or("unscoped_track");
            let destination_ref = handles
                .tracks
                .iter()
                .find_map(|(reference, id)| (*id == send.destination).then_some(reference.as_str()))
                .unwrap_or("unscoped_track");
            context_str.push_str(&format!(
                "- {source_ref} -> {destination_ref}: gain={:.1} dB, enabled={}, tap={}\n",
                send.gain.get(),
                send.enabled,
                if send.pre_fader {
                    "pre-fader"
                } else {
                    "post-fader"
                }
            ));
        }
    }

    if route.plugin_catalog && plan_kind == AiPlanKind::Effect {
        context_str.push_str("\n=== Available Plug-ins ===\n");
        context_str
            .push_str("Use only the supplied plugin_ref values. Never supply a raw plug-in ID.\n");
        let mut descriptors = float_plugin::PluginBackend::scan(&float_plugin::BuiltInBackend, &[]);
        descriptors
            .retain(|descriptor| descriptor.capability == float_plugin::PluginCapability::Effect);
        descriptors.sort_by_key(|descriptor| descriptor.plugin_id.qualified());
        for (plugin_index, descriptor) in descriptors.iter().enumerate() {
            let plugin_ref = format!("plugin_{}", plugin_index + 1);
            handles
                .plugins
                .insert(plugin_ref.clone(), descriptor.plugin_id.qualified());
            context_str.push_str(&format!(
                "- plugin_ref=\"{}\", name=\"{}\", role={:?}\n",
                plugin_ref, descriptor.name, descriptor.capability
            ));
            append_plugin_parameters(
                &mut context_str,
                &mut handles,
                &plugin_ref,
                &descriptor.plugin_id.id,
            );
        }
    }

    if matches!(
        plan_kind,
        AiPlanKind::MidiTrack | AiPlanKind::SongStructure | AiPlanKind::SongPart
    ) {
        let mut instruments = float_plugin::PluginBackend::scan(&float_plugin::BuiltInBackend, &[]);
        instruments.retain(|descriptor| {
            descriptor.capability == float_plugin::PluginCapability::Instrument
        });
        instruments.sort_by(|left, right| left.plugin_id.id.cmp(&right.plugin_id.id));
        context_str.push_str("\n=== MIDI instruments ===\n");
        for descriptor in instruments {
            let instrument_ref = format!(
                "instrument_{}",
                descriptor.plugin_id.id.replace("float.", "")
            );
            handles
                .plugins
                .insert(instrument_ref.clone(), descriptor.plugin_id.qualified());
            context_str.push_str(&format!(
                "- instrument_ref=\"{instrument_ref}\", name=\"{}\"\n",
                descriptor.name
            ));
        }
    }

    if plan_kind == AiPlanKind::AudioClip {
        context_str.push_str("\n=== Existing media allowlist ===\n");
        let mut entries = handles.media.keys().cloned().collect::<Vec<_>>();
        entries.sort();
        for media_ref in entries {
            let length = handles.media_lengths.get(&media_ref).copied().unwrap_or(0);
            context_str.push_str(&format!(
                "- media_ref=\"{media_ref}\", maximum_known_source_samples={length}\n"
            ));
        }
    }
    context_str.push_str("============================\n");
    AiProjectContext {
        text: context_str,
        handles,
    }
}

fn media_handle(handles: &mut AiAllowedHandles, media_id: MediaId) -> String {
    if let Some((reference, _)) = handles.media.iter().find(|(_, id)| **id == media_id) {
        return reference.clone();
    }
    let reference = format!("media_{}", handles.media.len() + 1);
    handles.media.insert(reference.clone(), media_id);
    reference
}

fn core_plugin_qualified(plugin_id: &float_core::PluginId) -> String {
    let backend = match plugin_id.backend {
        float_core::PluginBackendKind::BuiltIn => "builtin",
        float_core::PluginBackendKind::Clap => "clap",
        float_core::PluginBackendKind::Vst3 => "vst3",
        float_core::PluginBackendKind::Au => "au",
    };
    format!("{backend}:{}", plugin_id.id)
}

fn append_effect_parameters(
    context: &mut String,
    handles: &mut AiAllowedHandles,
    effect_ref: &str,
    instance_id: Uuid,
    current_params: &std::collections::BTreeMap<String, f64>,
    metadata: &[ParameterMetadata],
) {
    let prefix = format!("{instance_id}:");
    for (index, parameter) in metadata
        .iter()
        .filter(|parameter| parameter.id.starts_with(&prefix))
        .enumerate()
    {
        let parameter_ref = format!("param_{}", index + 1);
        let technical_id = parameter.id[prefix.len()..].to_owned();
        let current = current_params
            .get(&technical_id)
            .copied()
            .unwrap_or(parameter.default_value);
        handles
            .parameters
            .insert((effect_ref.to_owned(), parameter_ref.clone()), technical_id);
        context.push_str(&format!(
            "    - parameter_ref=\"{parameter_ref}\", name=\"{}\", range={}..{} {}, current={}, default={}, description=\"{}\"\n",
            parameter.name,
            parameter.minimum,
            parameter.maximum,
            parameter.unit,
            current,
            parameter.default_value,
            parameter.description
        ));
    }
}

fn append_plugin_parameters(
    context: &mut String,
    handles: &mut AiAllowedHandles,
    plugin_ref: &str,
    plugin_id: &str,
) {
    let Some(parameters) = float_core::builtin_effect_parameters(plugin_id) else {
        return;
    };
    for (index, parameter) in parameters.iter().enumerate() {
        let parameter_ref = format!("param_{}", index + 1);
        handles.parameters.insert(
            (plugin_ref.to_owned(), parameter_ref.clone()),
            parameter.id.to_owned(),
        );
        context.push_str(&format!(
            "    - parameter_ref=\"{parameter_ref}\", name=\"{}\", range={}..{} {}, default={}, description=\"{}\"\n",
            parameter.name,
            parameter.min,
            parameter.max,
            parameter.unit,
            parameter.default,
            parameter.description
        ));
    }
}

fn midi_summary(midi: &float_core::MidiClipContent, project: &DesktopStateView) -> String {
    let count = midi.notes.len();
    if count == 0 {
        return "Notes: 0; clip is silent".to_owned();
    }
    let minimum = midi.notes.iter().map(|note| note.key).min().unwrap_or(0);
    let maximum = midi.notes.iter().map(|note| note.key).max().unwrap_or(0);
    let mut pitch_classes = [0usize; 12];
    let mut velocity_sum = 0u64;
    for note in &midi.notes {
        pitch_classes[usize::from(note.key % 12)] += 1;
        velocity_sum += u64::from(note.velocity);
    }
    let class_names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let classes = pitch_classes
        .iter()
        .enumerate()
        .filter(|(_, amount)| **amount > 0)
        .map(|(index, amount)| format!("{}:{amount}", class_names[index]))
        .collect::<Vec<_>>()
        .join(",");
    let avg_velocity = velocity_sum as f64 / count as f64;
    let bar_ticks = project
        .meter_segments
        .first()
        .map(|segment| {
            i64::from(segment.time_signature().numerator()) * float_core::TICKS_PER_QUARTER * 4
                / i64::from(segment.time_signature().denominator())
        })
        .unwrap_or(4 * float_core::TICKS_PER_QUARTER);
    let occupied_bars = midi
        .notes
        .iter()
        .map(|note| (note.start.get() / bar_ticks).max(0))
        .collect::<std::collections::HashSet<_>>()
        .len()
        .max(1);
    let density = count as f64 / occupied_bars as f64;
    let mut summary = format!(
        "Notes: {count}; pitch range {}-{} (MIDI); pitch classes [{classes}]; avg velocity {:.1}; onset density {:.1}/bar",
        minimum, maximum, avg_velocity, density
    );
    if count <= 64 {
        let events = midi
            .notes
            .iter()
            .map(|note| format!("{}/{}/{}", note.start.get(), note.len.get(), note.key))
            .collect::<Vec<_>>()
            .join(" ");
        summary.push_str(&format!(
            "; events [start_tick/length_tick/pitch: {events}]"
        ));
    }
    summary
}

pub(crate) fn ai_plan_kind_for_prompt(prompt: &str) -> AiPlanKind {
    let normalized = prompt.to_lowercase();
    if [
        "whole song",
        "full song",
        "song",
        "compose",
        "楽曲",
        "全曲",
        "曲を作",
        "作曲",
        "16小節",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
    {
        return AiPlanKind::SongStructure;
    }
    if [
        "midi",
        "note",
        "melody",
        "counter melody",
        "メロディ",
        "ベース",
        "ドラム",
        "ノート",
        "音符",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
    {
        return AiPlanKind::MidiTrack;
    }
    if [
        "reverb",
        "delay",
        "compress",
        "equalizer",
        "plugin",
        "effect",
        " fx",
        "リバーブ",
        "ディレイ",
        "コンプ",
        "エフェクト",
        "プラグイン",
        "イコライザー",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
    {
        return AiPlanKind::Effect;
    }

    // Mixer edits must win over the generic Japanese placement verb below.
    // For example, "track 1 の gain を -3 dB にして" is a SetTrack change,
    // not an audio-media placement request. Keep this list intentionally
    // narrow: a noun alone ("what is gain?") must remain a conversational
    // Mix context request rather than gaining an edit schema.
    let mixer_parameter = [
        "gain",
        "volume",
        "pan",
        "mute",
        "solo",
        "fader",
        "ゲイン",
        "音量",
        "パン",
        "ミュート",
        "ソロ",
        "フェーダー",
    ]
    .iter()
    .any(|needle| normalized.contains(needle));
    let explicit_mixer_value = [
        "にして",
        "にする",
        "に設定",
        "を設定",
        "set to",
        "set the",
        "change",
        "adjust",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
        || normalized.contains("db");
    if mixer_parameter && explicit_mixer_value {
        return AiPlanKind::Mix;
    }

    if [
        "audio clip",
        "media clip",
        "place sample",
        "audio file",
        "sample file",
        "wav",
        "サンプル",
        "オーディオクリップ",
        "音声クリップ",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
    {
        return AiPlanKind::AudioClip;
    }
    AiPlanKind::Mix
}

pub(crate) fn ai_plan_schema(kind: AiPlanKind) -> serde_json::Value {
    match kind {
        AiPlanKind::Mix => {
            serde_json::to_value(schemars::schema_for!(AiMixPlan)).unwrap_or_default()
        }
        AiPlanKind::MidiTrack => {
            serde_json::to_value(schemars::schema_for!(AiMidiTrackPlan)).unwrap_or_default()
        }
        AiPlanKind::Effect => {
            serde_json::to_value(schemars::schema_for!(AiEffectPlan)).unwrap_or_default()
        }
        AiPlanKind::AudioClip => {
            serde_json::to_value(schemars::schema_for!(AiAudioClipPlan)).unwrap_or_default()
        }
        AiPlanKind::SongStructure => {
            serde_json::to_value(schemars::schema_for!(AiSongStructurePlan)).unwrap_or_default()
        }
        AiPlanKind::SongPart => {
            serde_json::to_value(schemars::schema_for!(AiSongPartPlan)).unwrap_or_default()
        }
    }
}

pub(crate) fn plan_issue(code: &str, message: impl Into<String>) -> AiValidationIssue {
    AiValidationIssue {
        code: code.to_owned(),
        message: message.into(),
    }
}

fn ai_alias_is_valid(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 32
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

pub(crate) fn compile_ai_plan(
    kind: AiPlanKind,
    value: &serde_json::Value,
    context: &AiProjectContext,
    project: &DesktopStateView,
) -> Result<(Batch, Option<MusicValidationSummary>), Vec<AiValidationIssue>> {
    let mut issues = Vec::new();
    let mut music_validation = None;
    let batch = match kind {
        AiPlanKind::Mix => {
            let plan: AiMixPlan = serde_json::from_value(value.clone()).map_err(|error| {
                vec![plan_issue(
                    "invalid_plan_schema",
                    format!("Mix plan schema is invalid: {error}"),
                )]
            })?;
            let mut commands = Vec::new();
            for (index, change) in plan.changes.into_iter().enumerate() {
                match change {
                    AiMixChange::SetTrack {
                        track_ref,
                        gain_db,
                        pan,
                        mute,
                        solo,
                    } => {
                        if !ai_alias_is_valid(&track_ref) {
                            issues.push(plan_issue(
                                "invalid_handle",
                                format!("Change {} has an invalid track_ref.", index + 1),
                            ));
                            continue;
                        }
                        let Some(track) = context.handles.tracks.get(&track_ref).copied() else {
                            issues.push(plan_issue("unknown_track_handle", format!("Change {} references an unknown track_ref; use only handles from the supplied allowlist.", index + 1)));
                            continue;
                        };
                        let mut found = false;
                        if let Some(value) = gain_db {
                            found = true;
                            match float_core::Db::new(value) {
                                Ok(value) => commands.push(float_core::Command::SetTrackParam(
                                    float_core::SetTrackParam { track, value: TrackParam::Volume(value) },
                                )),
                                Err(_) => issues.push(plan_issue("invalid_gain", "Track gain must be finite and non-negative infinity is not allowed.")),
                            }
                        }
                        if let Some(value) = pan {
                            found = true;
                            match float_core::Pan::new(value) {
                                Ok(value) => commands.push(float_core::Command::SetTrackParam(
                                    float_core::SetTrackParam {
                                        track,
                                        value: TrackParam::Pan(value),
                                    },
                                )),
                                Err(_) => issues.push(plan_issue(
                                    "invalid_pan",
                                    "Track pan must be a finite value between -1 and 1.",
                                )),
                            }
                        }
                        for (value, parameter) in [(mute, 0), (solo, 1)] {
                            if let Some(value) = value {
                                found = true;
                                commands.push(float_core::Command::SetTrackParam(
                                    float_core::SetTrackParam {
                                        track,
                                        value: if parameter == 0 {
                                            TrackParam::Mute(value)
                                        } else {
                                            TrackParam::Solo(value)
                                        },
                                    },
                                ));
                            }
                        }
                        if !found {
                            issues.push(plan_issue(
                                "empty_change",
                                format!("Change {} does not set any mixer parameter.", index + 1),
                            ));
                        }
                    }
                    AiMixChange::SetClipGain { clip_ref, gain_db } => {
                        if !ai_alias_is_valid(&clip_ref) {
                            issues.push(plan_issue(
                                "invalid_handle",
                                format!("Change {} has an invalid clip_ref.", index + 1),
                            ));
                            continue;
                        }
                        let Some(clip) = context.handles.clips.get(&clip_ref).copied() else {
                            issues.push(plan_issue(
                                "unknown_clip_handle",
                                format!("Change {} references an unknown clip_ref.", index + 1),
                            ));
                            continue;
                        };
                        match float_core::Db::new(gain_db) {
                            Ok(gain) => commands.push(float_core::Command::SetClipGain(
                                float_core::SetClipGain { clip, gain },
                            )),
                            Err(_) => {
                                issues.push(plan_issue("invalid_gain", "Clip gain must be finite."))
                            }
                        }
                    }
                }
            }
            Batch::new(plan.label, commands)
        }
        AiPlanKind::MidiTrack => {
            let plan: AiMidiTrackPlan = serde_json::from_value(value.clone()).map_err(|error| {
                vec![plan_issue(
                    "invalid_plan_schema",
                    format!("MIDI plan schema is invalid: {error}"),
                )]
            })?;
            let result = compile_midi_track_plan(&plan, project, context, &mut issues);
            music_validation = result.1;
            Batch::new(plan.label, result.0)
        }
        AiPlanKind::Effect => {
            let plan: AiEffectPlan = serde_json::from_value(value.clone()).map_err(|error| {
                vec![plan_issue(
                    "invalid_plan_schema",
                    format!("Effect plan schema is invalid: {error}"),
                )]
            })?;
            let mut commands = Vec::new();
            let mut effect_refs = context.handles.effects.clone();
            let mut effect_plugin_refs = context.handles.effect_plugin_refs.clone();
            let mut plugin_params = context.handles.parameters.clone();
            let plugin_ids = context.handles.plugins.clone();
            for (index, change) in plan.actions.into_iter().enumerate() {
                match change {
                    AiEffectAction::Insert {
                        track_ref,
                        plugin_ref,
                        effect_ref,
                        at,
                    } => {
                        let (Some(track), Some(plugin_id)) = (
                            context.handles.tracks.get(&track_ref).copied(),
                            plugin_ids.get(&plugin_ref).cloned(),
                        ) else {
                            issues.push(plan_issue("unknown_effect_handle", format!("Effect action {} references an unknown track_ref or plugin_ref.", index + 1)));
                            continue;
                        };
                        if !ai_alias_is_valid(&effect_ref) || effect_refs.contains_key(&effect_ref)
                        {
                            issues.push(plan_issue(
                                "invalid_effect_alias",
                                format!(
                                    "Effect action {} needs a unique batch-local effect_ref.",
                                    index + 1
                                ),
                            ));
                            continue;
                        }
                        let instance = float_core::InstanceId::from_uuid(Uuid::new_v4());
                        effect_refs.insert(effect_ref.clone(), instance);
                        effect_plugin_refs.insert(effect_ref.clone(), plugin_ref.clone());
                        for ((parameter_owner, parameter_ref), parameter_id) in
                            &context.handles.parameters
                        {
                            if parameter_owner == &plugin_ref {
                                plugin_params.insert(
                                    (effect_ref.clone(), parameter_ref.clone()),
                                    parameter_id.clone(),
                                );
                            }
                        }
                        commands.push(float_core::Command::InsertEffect(
                            float_core::InsertEffect {
                                track,
                                instance,
                                plugin_id,
                                at,
                            },
                        ));
                    }
                    AiEffectAction::SetParameter {
                        effect_ref,
                        parameter_ref,
                        value,
                    } => {
                        let Some(instance) = effect_refs.get(&effect_ref).copied() else {
                            issues.push(plan_issue(
                                "unknown_effect_handle",
                                format!(
                                    "Effect action {} references an unknown effect_ref.",
                                    index + 1
                                ),
                            ));
                            continue;
                        };
                        let plugin_ref = effect_plugin_refs.get(&effect_ref);
                        let param_id = plugin_params
                            .get(&(effect_ref.clone(), parameter_ref.clone()))
                            .or_else(|| {
                                plugin_ref.and_then(|plugin_ref| {
                                    plugin_params.get(&(plugin_ref.clone(), parameter_ref.clone()))
                                })
                            })
                            .cloned();
                        let Some(param_id) = param_id else {
                            issues.push(plan_issue("unknown_parameter_handle", format!("Effect action {} references an unavailable parameter_ref; only listed parameters may be edited.", index + 1)));
                            continue;
                        };
                        commands.push(float_core::Command::SetEffectParam(
                            float_core::SetEffectParam {
                                instance,
                                param_id,
                                value,
                            },
                        ));
                    }
                    AiEffectAction::SetEnabled {
                        effect_ref,
                        enabled,
                    } => {
                        if let Some(instance) = effect_refs.get(&effect_ref).copied() {
                            commands.push(float_core::Command::SetEffectEnabled(
                                float_core::SetEffectEnabled { instance, enabled },
                            ));
                        } else {
                            issues.push(plan_issue(
                                "unknown_effect_handle",
                                format!(
                                    "Effect action {} references an unknown effect_ref.",
                                    index + 1
                                ),
                            ));
                        }
                    }
                }
            }
            let _ = effect_plugin_refs;
            Batch::new(plan.label, commands)
        }
        AiPlanKind::AudioClip => {
            let plan: AiAudioClipPlan = serde_json::from_value(value.clone()).map_err(|error| {
                vec![plan_issue(
                    "invalid_plan_schema",
                    format!("Audio clip plan schema is invalid: {error}"),
                )]
            })?;
            let mut commands = Vec::new();
            for (index, request) in plan.clips.into_iter().enumerate() {
                let (Some(track), Some(media)) = (
                    context.handles.tracks.get(&request.track_ref).copied(),
                    context.handles.media.get(&request.media_ref).copied(),
                ) else {
                    issues.push(plan_issue("not_allowlisted", format!("Audio clip {} references a track or media handle outside the supplied allowlist.", index + 1)));
                    continue;
                };
                let source_start = match i64::try_from(request.source_start_sample) {
                    Ok(value) => value,
                    Err(_) => {
                        issues.push(plan_issue(
                            "invalid_media_range",
                            format!("Audio clip {} source offset is too large.", index + 1),
                        ));
                        continue;
                    }
                };
                let length = match i64::try_from(request.length_samples) {
                    Ok(value) if value > 0 => value,
                    _ => {
                        issues.push(plan_issue("invalid_media_range", format!("Audio clip {} length must be positive and within the supported range.", index + 1)));
                        continue;
                    }
                };
                let end = source_start.checked_add(length);
                if source_start < 0
                    || end.is_none()
                    || context
                        .handles
                        .media_lengths
                        .get(&request.media_ref)
                        .is_some_and(|known| end.unwrap_or(i64::MAX) > *known)
                {
                    issues.push(plan_issue(
                        "media_range_out_of_bounds",
                        format!(
                            "Audio clip {} source range exceeds the allowlisted media range.",
                            index + 1
                        ),
                    ));
                    continue;
                }
                let (Ok(source_start), Ok(start_sample), Ok(content), Ok(extent)) = (
                    float_core::SampleTime::new(source_start),
                    i64::try_from(request.start_sample).map_err(|_| ()),
                    float_core::AudioClipContent::new(
                        media,
                        float_core::SampleTime::new(source_start)
                            .unwrap_or(float_core::SampleTime::ZERO),
                        length,
                        float_core::StretchMode::None,
                    ),
                    float_core::ClipExtent::samples(length),
                ) else {
                    issues.push(plan_issue(
                        "invalid_audio_clip",
                        format!(
                            "Audio clip {} contains an invalid sample position or extent.",
                            index + 1
                        ),
                    ));
                    continue;
                };
                let clip = ClipId::from_uuid(Uuid::new_v4());
                commands.push(float_core::Command::AddClip(float_core::AddClip {
                    track,
                    clip,
                    placement: float_core::ClipPlacement::Absolute {
                        start: float_core::SampleTime::new(start_sample)
                            .unwrap_or(float_core::SampleTime::ZERO),
                    },
                    extent,
                    content: float_core::ClipContent::Audio(content),
                }));
                let _ = source_start;
            }
            Batch::new(plan.label, commands)
        }
        AiPlanKind::SongStructure | AiPlanKind::SongPart => {
            issues.push(plan_issue("staged_plan_required", "A staged song plan must be completed by the song-generation coordinator before it can become a Draft."));
            Batch::new("Incomplete staged song", Vec::new())
        }
    };
    if !issues.is_empty() {
        return Err(issues);
    }
    if batch.commands.is_empty() {
        return Err(vec![plan_issue(
            "empty_plan",
            "The plan did not produce any project edits.",
        )]);
    }
    Ok((batch, music_validation))
}

fn compile_midi_track_plan(
    plan: &AiMidiTrackPlan,
    project: &DesktopStateView,
    context: &AiProjectContext,
    issues: &mut Vec<AiValidationIssue>,
) -> (Vec<float_core::Command>, Option<MusicValidationSummary>) {
    if !ai_alias_is_valid(&plan.track_ref) {
        issues.push(plan_issue("invalid_track_alias", "track_ref must be a short batch-local alias containing lowercase letters, digits, and underscores."));
        return (Vec::new(), None);
    }
    if plan.bars == 0 || plan.bars > 64 || plan.start_bar == 0 || plan.start_bar > 4096 {
        issues.push(plan_issue(
            "invalid_song_range",
            "MIDI tracks must begin within bars 1-4096 and contain 1-64 bars.",
        ));
        return (Vec::new(), None);
    }
    if plan.notes.is_empty() || plan.notes.len() > 2048 {
        issues.push(plan_issue(
            "invalid_note_count",
            "A MIDI track must contain 1-2048 notes.",
        ));
        return (Vec::new(), None);
    }
    let start_tick = match project_bar_start_tick(project, plan.start_bar) {
        Ok(value) => value,
        Err(message) => {
            issues.push(plan_issue("invalid_bar_position", message));
            return (Vec::new(), None);
        }
    };
    let end_bar = plan.start_bar.saturating_add(u32::from(plan.bars));
    let end_tick = match project_bar_start_tick(project, end_bar) {
        Ok(value) => value,
        Err(message) => {
            issues.push(plan_issue("invalid_bar_range", message));
            return (Vec::new(), None);
        }
    };
    let extent_ticks = end_tick - start_tick;
    if extent_ticks <= 0 {
        issues.push(plan_issue(
            "invalid_song_range",
            "The generated MIDI range must have positive musical length.",
        ));
        return (Vec::new(), None);
    }
    let mut notes = Vec::with_capacity(plan.notes.len());
    for (index, note) in plan.notes.iter().enumerate() {
        if note.velocity > 127 {
            issues.push(plan_issue(
                "invalid_velocity",
                format!("Note {} velocity must be 0-127.", index + 1),
            ));
            continue;
        }
        let start = beats_to_ticks(note.start_beats);
        let length = beats_to_ticks(note.length_beats);
        let (Some(start), Some(length)) = (start, length) else {
            issues.push(plan_issue(
                "invalid_note_time",
                format!(
                    "Note {} needs finite non-negative start_beats and a positive length_beats.",
                    index + 1
                ),
            ));
            continue;
        };
        let end = start.checked_add(length);
        if length <= 0 || end.is_none_or(|end| end > extent_ticks) {
            issues.push(plan_issue(
                "note_outside_clip",
                format!(
                    "Note {} extends past the requested {}-bar clip.",
                    index + 1,
                    plan.bars
                ),
            ));
            continue;
        }
        notes.push(float_core::Note {
            start: float_core::BeatTick::new(start).unwrap_or(float_core::BeatTick::ZERO),
            len: float_core::BeatTick::new(length).unwrap_or(float_core::BeatTick::ZERO),
            key: note.pitch,
            velocity: note.velocity,
            channel: 0,
        });
    }
    let validation = validate_music_notes(
        &notes,
        extent_ticks,
        plan.min_pitch,
        plan.max_pitch,
        plan.scale_pitch_classes.as_deref(),
        usize::from(plan.max_polyphony.unwrap_or(16)),
        issues,
    );
    if !issues.is_empty() {
        return (Vec::new(), Some(validation));
    }
    let track = TrackId::from_uuid(Uuid::new_v4());
    let clip = ClipId::from_uuid(Uuid::new_v4());
    let instrument_ref = plan.instrument_ref.as_deref().unwrap_or("instrument_synth");
    let Some(instrument_id) = context.handles.plugins.get(instrument_ref) else {
        issues.push(plan_issue(
            "unknown_instrument_handle",
            "instrument_ref must match one of the supplied MIDI instrument handles.",
        ));
        return (Vec::new(), Some(validation));
    };
    if !instrument_id.starts_with("builtin:") {
        issues.push(plan_issue(
            "unsupported_instrument",
            "Only installed built-in MIDI instruments are available to this plan.",
        ));
        return (Vec::new(), Some(validation));
    }
    let instrument = float_core::InstanceId::from_uuid(Uuid::new_v4());
    let content = float_core::MidiClipContent {
        notes,
        events: Vec::new(),
        local_start: float_core::BeatTick::ZERO,
        local_len: float_core::BeatTick::new(extent_ticks).unwrap_or(float_core::BeatTick::ZERO),
    };
    let commands = vec![
        float_core::Command::AddTrack(float_core::AddTrack {
            id: track,
            kind: float_core::TrackKind::Midi,
            name: plan.name.clone(),
        }),
        float_core::Command::InsertEffect(float_core::InsertEffect {
            track,
            instance: instrument,
            plugin_id: instrument_id.clone(),
            at: 0,
        }),
        float_core::Command::AddClip(float_core::AddClip {
            track,
            clip,
            placement: float_core::ClipPlacement::Musical {
                start: float_core::BeatTick::new(start_tick).unwrap_or(float_core::BeatTick::ZERO),
            },
            extent: float_core::ClipExtent::Musical {
                len: float_core::BeatTick::new(extent_ticks).unwrap_or(float_core::BeatTick::ZERO),
            },
            content: float_core::ClipContent::Midi(content),
        }),
    ];
    (commands, Some(validation))
}

pub(crate) fn project_bar_start_tick(project: &DesktopStateView, bar: u32) -> Result<i64, String> {
    if bar == 0 {
        return Err("Bars are one-based.".to_owned());
    }
    let Some(first) = project.meter_segments.first() else {
        let ticks = (i64::from(bar - 1))
            .checked_mul(4 * float_core::TICKS_PER_QUARTER)
            .ok_or_else(|| "Bar position exceeds the supported timeline range.".to_owned())?;
        return Ok(ticks);
    };
    let mut current_start_tick = 0i64;
    let mut current_bar = 1u32;
    let mut signature = first.time_signature();
    for segment in project.meter_segments.iter().skip(1) {
        let bar_ticks = meter_bar_ticks(signature)?;
        let delta = segment.start_beat().get() - current_start_tick;
        if delta < 0 || delta % bar_ticks != 0 {
            return Err("The current time-signature map changes away from a bar boundary; the requested bar cannot be resolved safely.".to_owned());
        }
        let bars_in_segment = u32::try_from(delta / bar_ticks)
            .map_err(|_| "The current meter map exceeds the supported bar range.".to_owned())?;
        let next_bar = current_bar.saturating_add(bars_in_segment);
        if bar < next_bar {
            return current_start_tick
                .checked_add(i64::from(bar - current_bar) * bar_ticks)
                .ok_or_else(|| "Bar position exceeds the supported timeline range.".to_owned());
        }
        current_start_tick = segment.start_beat().get();
        current_bar = next_bar;
        signature = segment.time_signature();
    }
    current_start_tick
        .checked_add(i64::from(bar - current_bar).saturating_mul(meter_bar_ticks(signature)?))
        .ok_or_else(|| "Bar position exceeds the supported timeline range.".to_owned())
}

fn meter_bar_ticks(signature: float_core::TimeSignature) -> Result<i64, String> {
    float_core::TICKS_PER_QUARTER
        .checked_mul(i64::from(signature.numerator()))
        .and_then(|ticks| ticks.checked_mul(4))
        .map(|ticks| ticks / i64::from(signature.denominator()))
        .filter(|ticks| *ticks > 0)
        .ok_or_else(|| "The active meter has an invalid bar length.".to_owned())
}

pub(crate) fn beats_to_ticks(beats: f64) -> Option<i64> {
    if !beats.is_finite() || !(0.0..=1_000_000.0).contains(&beats) {
        return None;
    }
    let ticks = (beats * float_core::TICKS_PER_QUARTER as f64).round();
    (ticks.is_finite() && ticks <= i64::MAX as f64).then_some(ticks as i64)
}

pub(crate) fn validate_music_notes(
    notes: &[float_core::Note],
    extent_ticks: i64,
    min_pitch: Option<u8>,
    max_pitch: Option<u8>,
    scale: Option<&[u8]>,
    max_polyphony: usize,
    issues: &mut Vec<AiValidationIssue>,
) -> MusicValidationSummary {
    let minimum = notes.iter().map(|note| note.key).min();
    let maximum = notes.iter().map(|note| note.key).max();
    if min_pitch.zip(max_pitch).is_some_and(|(min, max)| min > max) {
        issues.push(plan_issue(
            "invalid_pitch_range",
            "min_pitch must be less than or equal to max_pitch.",
        ));
    }
    if scale.is_some_and(|classes| classes.is_empty() || classes.iter().any(|value| *value > 11)) {
        issues.push(plan_issue(
            "invalid_scale",
            "scale_pitch_classes must contain MIDI pitch classes from 0 through 11.",
        ));
    }
    let mut seen = std::collections::HashSet::new();
    let mut events = Vec::with_capacity(notes.len() * 2);
    let mut warnings = Vec::new();
    for (index, note) in notes.iter().enumerate() {
        let start = note.start.get();
        let end = start.saturating_add(note.len.get());
        if note.len.get() <= 0 || start < 0 || end > extent_ticks {
            issues.push(plan_issue(
                "note_outside_clip",
                format!(
                    "Note {} is outside the MIDI clip's musical extent.",
                    index + 1
                ),
            ));
        }
        if !seen.insert((start, note.len.get(), note.key)) {
            issues.push(plan_issue(
                "duplicate_note",
                format!(
                    "Note {} duplicates an existing note with the same start, length, and pitch.",
                    index + 1
                ),
            ));
        }
        if min_pitch.is_some_and(|minimum| note.key < minimum)
            || max_pitch.is_some_and(|maximum| note.key > maximum)
        {
            issues.push(plan_issue(
                "pitch_out_of_range",
                format!("Note {} is outside the requested pitch range.", index + 1),
            ));
        }
        if scale.is_some_and(|classes| !classes.contains(&(note.key % 12))) {
            issues.push(plan_issue(
                "scale_mismatch",
                format!("Note {} is outside the requested scale.", index + 1),
            ));
        }
        events.push((start, 1i8));
        events.push((end, -1i8));
    }
    events.sort_by_key(|event| (event.0, event.1));
    let mut active = 0usize;
    let mut peak = 0usize;
    for (_, delta) in events {
        if delta < 0 {
            active = active.saturating_sub(1);
        } else {
            active += 1;
            peak = peak.max(active);
        }
    }
    if max_polyphony == 0 || peak > max_polyphony {
        issues.push(plan_issue(
            "polyphony_exceeded",
            format!(
                "The part reaches {peak} simultaneous notes; maximum allowed is {max_polyphony}."
            ),
        ));
    }
    if notes.len() < 2 {
        warnings.push(
            "The part is very sparse; confirm that this is musically intentional.".to_owned(),
        );
    }
    if peak > 8 {
        warnings.push(format!("Peak polyphony is {peak} notes."));
    }
    MusicValidationSummary {
        note_count: notes.len(),
        min_pitch: minimum,
        max_pitch: maximum,
        peak_polyphony: peak,
        warnings,
    }
}

pub(crate) fn validate_song_structure(
    plan: &AiSongStructurePlan,
) -> Result<(), Vec<AiValidationIssue>> {
    let mut issues = Vec::new();
    if plan.title.trim().is_empty() || plan.title.chars().count() > 120 {
        issues.push(plan_issue(
            "invalid_song_title",
            "Song title must contain 1-120 visible characters.",
        ));
    }
    if plan.bars == 0 || plan.bars > 64 {
        issues.push(plan_issue(
            "invalid_song_length",
            "Song plans must contain 1-64 bars.",
        ));
    }
    if plan.sections.is_empty() || plan.sections.len() > 16 {
        issues.push(plan_issue(
            "invalid_section_count",
            "Song plans must contain 1-16 sections.",
        ));
    } else {
        let mut expected_start = 1u8;
        for (index, section) in plan.sections.iter().enumerate() {
            if section.start_bar != expected_start || section.bars == 0 {
                issues.push(plan_issue(
                    "noncontiguous_sections",
                    format!(
                        "Section {} must start at bar {} and have positive length.",
                        index + 1,
                        expected_start
                    ),
                ));
            }
            expected_start = section.start_bar.saturating_add(section.bars);
            if section.harmony.chars().count() > 80 || section.density.chars().count() > 40 {
                issues.push(plan_issue(
                    "oversized_section_metadata",
                    format!("Section {} has overly long metadata.", index + 1),
                ));
            }
        }
        if expected_start != plan.bars.saturating_add(1) {
            issues.push(plan_issue(
                "incomplete_section_map",
                "Sections must cover every bar exactly once from bar 1 through the song end.",
            ));
        }
    }
    if plan.tracks.is_empty() || plan.tracks.len() > 4 {
        issues.push(plan_issue(
            "invalid_track_count",
            "Staged song generation supports 1-4 MIDI tracks per request.",
        ));
    }
    let mut aliases = std::collections::HashSet::new();
    for (index, track) in plan.tracks.iter().enumerate() {
        if !ai_alias_is_valid(&track.track_ref) || !aliases.insert(track.track_ref.as_str()) {
            issues.push(plan_issue(
                "invalid_track_alias",
                format!(
                    "Track {} needs a unique lowercase batch-local track_ref.",
                    index + 1
                ),
            ));
        }
        if track.name.trim().is_empty() || track.name.chars().count() > 80 {
            issues.push(plan_issue(
                "invalid_track_name",
                format!(
                    "Track {} name must contain 1-80 visible characters.",
                    index + 1
                ),
            ));
        }
        if track.min_pitch > track.max_pitch {
            issues.push(plan_issue(
                "invalid_pitch_range",
                format!("Track {} min_pitch must not exceed max_pitch.", index + 1),
            ));
        }
        if track.role.trim().is_empty() || track.role.chars().count() > 48 {
            issues.push(plan_issue(
                "invalid_track_role",
                format!("Track {} needs a short musical role.", index + 1),
            ));
        }
    }
    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

pub(crate) fn compile_ai_song_plan(
    structure: &AiSongStructurePlan,
    parts: &HashMap<String, AiSongPartPlan>,
    project: &DesktopStateView,
    context: &AiProjectContext,
) -> Result<(Batch, MusicValidationSummary), Vec<AiValidationIssue>> {
    validate_song_structure(structure)?;
    let start_tick = project_bar_start_tick(project, 1)
        .map_err(|message| vec![plan_issue("invalid_bar_position", message)])?;
    let end_tick = project_bar_start_tick(project, u32::from(structure.bars) + 1)
        .map_err(|message| vec![plan_issue("invalid_bar_range", message)])?;
    let extent_ticks = end_tick - start_tick;
    if extent_ticks <= 0 {
        return Err(vec![plan_issue(
            "invalid_song_range",
            "The song has no positive musical extent in the active meter map.",
        )]);
    }
    let mut commands = Vec::with_capacity(structure.tracks.len() * 3);
    let mut summary = MusicValidationSummary::default();
    let mut all_issues = Vec::new();
    for track_plan in &structure.tracks {
        let Some(part) = parts.get(&track_plan.track_ref) else {
            all_issues.push(plan_issue(
                "missing_track_part",
                format!("Track {} has no generated MIDI part.", track_plan.track_ref),
            ));
            continue;
        };
        if part.notes.is_empty() || part.notes.len() > 2048 {
            all_issues.push(plan_issue(
                "invalid_note_count",
                format!("Track {} must contain 1-2048 notes.", track_plan.track_ref),
            ));
            continue;
        }
        let mut notes = Vec::with_capacity(part.notes.len());
        for (index, note) in part.notes.iter().enumerate() {
            let (Some(start), Some(length)) = (
                beats_to_ticks(note.start_beats),
                beats_to_ticks(note.length_beats),
            ) else {
                all_issues.push(plan_issue(
                    "invalid_note_time",
                    format!(
                        "Track {} note {} has invalid timing.",
                        track_plan.track_ref,
                        index + 1
                    ),
                ));
                continue;
            };
            let end = start.checked_add(length);
            if length <= 0 || end.is_none_or(|end| end > extent_ticks) {
                all_issues.push(plan_issue(
                    "note_outside_clip",
                    format!(
                        "Track {} note {} extends past the song range.",
                        track_plan.track_ref,
                        index + 1
                    ),
                ));
                continue;
            }
            if note.velocity > 127 {
                all_issues.push(plan_issue(
                    "invalid_velocity",
                    format!(
                        "Track {} note {} velocity must be 0-127.",
                        track_plan.track_ref,
                        index + 1
                    ),
                ));
                continue;
            }
            notes.push(float_core::Note {
                start: float_core::BeatTick::new(start).unwrap_or(float_core::BeatTick::ZERO),
                len: float_core::BeatTick::new(length).unwrap_or(float_core::BeatTick::ZERO),
                key: note.pitch,
                velocity: note.velocity,
                channel: 0,
            });
        }
        let mut track_issues = Vec::new();
        let track_summary = validate_music_notes(
            &notes,
            extent_ticks,
            Some(track_plan.min_pitch),
            Some(track_plan.max_pitch),
            part.scale_pitch_classes.as_deref(),
            usize::from(part.max_polyphony.unwrap_or(16)),
            &mut track_issues,
        );
        all_issues.extend(track_issues);
        summary.note_count += track_summary.note_count;
        summary.min_pitch = min_optional(summary.min_pitch, track_summary.min_pitch);
        summary.max_pitch = max_optional(summary.max_pitch, track_summary.max_pitch);
        summary.peak_polyphony = summary.peak_polyphony.max(track_summary.peak_polyphony);
        summary.warnings.extend(track_summary.warnings);

        let instrument_ref = if track_plan.role.to_lowercase().contains("drum")
            || track_plan.role.to_lowercase().contains("percussion")
        {
            "instrument_drums"
        } else {
            "instrument_synth"
        };
        let Some(plugin_id) = context.handles.plugins.get(instrument_ref) else {
            all_issues.push(plan_issue(
                "instrument_unavailable",
                format!(
                    "No built-in instrument is available for track {}.",
                    track_plan.track_ref
                ),
            ));
            continue;
        };
        let track = TrackId::from_uuid(Uuid::new_v4());
        let clip = ClipId::from_uuid(Uuid::new_v4());
        let instrument = float_core::InstanceId::from_uuid(Uuid::new_v4());
        commands.push(float_core::Command::AddTrack(float_core::AddTrack {
            id: track,
            kind: float_core::TrackKind::Midi,
            name: track_plan.name.clone(),
        }));
        commands.push(float_core::Command::InsertEffect(
            float_core::InsertEffect {
                track,
                instance: instrument,
                plugin_id: plugin_id.clone(),
                at: 0,
            },
        ));
        commands.push(float_core::Command::AddClip(float_core::AddClip {
            track,
            clip,
            placement: float_core::ClipPlacement::Musical {
                start: float_core::BeatTick::new(start_tick).unwrap_or(float_core::BeatTick::ZERO),
            },
            extent: float_core::ClipExtent::Musical {
                len: float_core::BeatTick::new(extent_ticks).unwrap_or(float_core::BeatTick::ZERO),
            },
            content: float_core::ClipContent::Midi(float_core::MidiClipContent {
                notes,
                events: Vec::new(),
                local_start: float_core::BeatTick::ZERO,
                local_len: float_core::BeatTick::new(extent_ticks)
                    .unwrap_or(float_core::BeatTick::ZERO),
            }),
        }));
    }
    if !all_issues.is_empty() {
        return Err(all_issues);
    }
    Ok((Batch::new(structure.title.clone(), commands), summary))
}

fn min_optional(left: Option<u8>, right: Option<u8>) -> Option<u8> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.min(right)),
        (left, right) => left.or(right),
    }
}

fn max_optional(left: Option<u8>, right: Option<u8>) -> Option<u8> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (left, right) => left.or(right),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_schemas_expose_aliases_without_batch_ids_or_commands() {
        let mix = ai_plan_schema(AiPlanKind::Mix).to_string();
        assert!(mix.contains("track_ref"));
        assert!(mix.contains("clip_ref"));
        assert!(!mix.contains("media_id"));
        assert!(!mix.contains("commands"));
        assert!(!mix.contains("uuid"));
        assert!(mix.len() < 8 * 1024);

        let audio = ai_plan_schema(AiPlanKind::AudioClip).to_string();
        assert!(audio.contains("media_ref"));
        assert!(!audio.contains("media_id"));
        assert!(!audio.contains("uuid"));
        assert!(audio.len() < 8 * 1024);

        let midi = ai_plan_schema(AiPlanKind::MidiTrack).to_string();
        assert!(midi.contains("track_ref"));
        assert!(midi.contains("instrument_ref"));
        assert!(!midi.contains("commands"));
        assert!(!midi.contains("uuid"));
        assert!(midi.len() < 8 * 1024);
    }

    #[test]
    fn context_plan_keeps_mixer_gain_edits_on_the_mix_schema() {
        let prompt = "このトラックのgainを-3 dBにして";
        let route = crate::jev_router::deterministic_route(prompt, true, true, false)
            .expect("explicit mixer edit should be deterministic");
        let plan = ContextPlan::for_request(prompt, &route);
        assert_eq!(plan.plan_kind, AiPlanKind::Mix);
        assert!(plan.command_schema);
        let schema = ai_plan_schema(plan.plan_kind).to_string();
        assert!(schema.contains("gain_db"));
        assert!(!schema.contains("media_ref"));
    }

    #[test]
    fn deterministic_gain_helpers_parse_delta_and_keep_first_tie() {
        assert_eq!(
            relative_gain_delta("最も音量の大きいトラックを2 db下げる"),
            Some(-2.0)
        );
        assert_eq!(relative_gain_delta("raise gain 1.5 db"), Some(1.5));
        assert_eq!(loudest_index([0.0, 0.0, -3.0].into_iter()), Some(0));
    }

    #[test]
    fn deterministic_gain_helpers_reject_unbounded_or_directionless_edits() {
        assert_eq!(relative_gain_delta("ゲインを1 dbにする"), None);
        assert_eq!(relative_gain_delta("ゲインを25 db下げる"), None);
    }

    #[test]
    fn explicit_audio_asset_placement_uses_the_audio_clip_schema() {
        let prompt = "サンプルをこのトラックに配置して";
        let route = crate::jev_router::deterministic_route(prompt, true, true, false)
            .expect("explicit audio placement should be deterministic");
        let plan = ContextPlan::for_request(prompt, &route);
        assert_eq!(plan.plan_kind, AiPlanKind::AudioClip);
        assert!(plan.command_schema);
        assert!(
            ai_plan_schema(plan.plan_kind)
                .to_string()
                .contains("media_ref")
        );
    }

    #[test]
    fn midi_validation_rejects_duplicates_scale_violations_and_excess_polyphony() {
        let note = float_core::Note {
            start: float_core::BeatTick::ZERO,
            len: float_core::BeatTick::new(float_core::TICKS_PER_QUARTER).unwrap(),
            key: 61,
            velocity: 96,
            channel: 0,
        };
        let notes = [note, note];
        let scale = [0, 2, 4, 5, 7, 9, 11];
        let mut issues = Vec::new();

        let summary = validate_music_notes(
            &notes,
            float_core::TICKS_PER_QUARTER * 2,
            Some(60),
            Some(72),
            Some(&scale),
            1,
            &mut issues,
        );

        assert_eq!(summary.note_count, 2);
        assert_eq!(summary.peak_polyphony, 2);
        let codes = issues
            .iter()
            .map(|issue| issue.code.as_str())
            .collect::<Vec<_>>();
        assert!(codes.contains(&"duplicate_note"));
        assert!(codes.contains(&"scale_mismatch"));
        assert!(codes.contains(&"polyphony_exceeded"));
    }
}
