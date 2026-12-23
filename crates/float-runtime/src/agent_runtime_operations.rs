//! Shared Agent operations backed by live audio and plug-in runtime state.
//!
//! These complement the typed Command API with live measurements and temporary
//! audition controls. Persistent parameter edits remain ordinary Commands.

use crate::facade::DesktopFacade;
use float_core::InstanceId;
use float_engine::{AudioBackendAdapter, CpalBackend};
use float_tools::{AgentToolDescription, ToolError, ToolErrorCode, ToolResult};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Empty {}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct InstanceArgs {
    instance_id: InstanceId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PluginStateArgs {
    instance_id: InstanceId,
    known_revision: Option<u64>,
    known_generation: Option<u64>,
    /// Read bounded, non-RT AU parameter observations instead of metadata defaults.
    #[serde(default)]
    read_live_values: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct PluginParameterPreviewArgs {
    instance_id: InstanceId,
    param_id: String,
    value: f64,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct TriggerNoteArgs {
    instance_id: InstanceId,
    note: u8,
    velocity: u8,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReinstantiateArgs {
    instance_id: Option<InstanceId>,
}

fn description<T: JsonSchema>(method: &str, description: &str) -> AgentToolDescription {
    AgentToolDescription {
        method: method.to_owned(),
        description: description.to_owned(),
        parameters: serde_json::to_value(schemars::schema_for!(T))
            .unwrap_or_else(|_| json!({"type":"object","additionalProperties":false})),
    }
}

fn decode<T: serde::de::DeserializeOwned>(params: Value) -> ToolResult<T> {
    float_tools::decode_operation_arguments(
        params,
        "Invalid runtime operation arguments; consult get_agent_tools.",
    )
}

fn encode<T: Serialize>(value: T) -> ToolResult<Value> {
    serde_json::to_value(value)
        .map_err(|_| ToolError::new(ToolErrorCode::Internal, "Cannot encode runtime result."))
}

fn validate_empty(params: &Value) -> ToolResult<()> {
    decode::<Empty>(params.clone()).map(|_| ())
}

fn reinstantiate_error(error: crate::facade::DesktopError) -> ToolError {
    error
        .graph_activation_refusal()
        .unwrap_or_else(|| runtime_error(error))
}

fn runtime_error(_error: impl std::fmt::Display) -> ToolError {
    ToolError::new(
        ToolErrorCode::Internal,
        "The requested live runtime operation failed.",
    )
}

// Keep GUI projections numeric, but never tell an AI that a foreign metadata
// default is the current value of an opaque restored preset.
fn annotate_plugin_parameters(
    state: &mut Value,
    backend: float_core::PluginBackendKind,
    overrides: &std::collections::BTreeMap<String, f64>,
    mut read: impl FnMut(&str) -> Option<f64>,
) {
    let Some(parameters) = state["parameters"].as_array_mut() else {
        return;
    };
    for parameter in parameters {
        let id = parameter["id"].as_str().unwrap_or("").to_owned();
        let (value, source) = if backend == float_core::PluginBackendKind::BuiltIn {
            (parameter["value"].clone(), "project")
        } else if let Some(value) = read(&id).filter(|value| value.is_finite()) {
            (json!(value), "live")
        } else if let Some(value) = overrides.get(&id) {
            (json!(value), "project_override")
        } else {
            (Value::Null, "unobserved")
        };
        parameter["value"] = value;
        parameter["value_source"] = json!(source);
    }
}

/// Observe foreign state without representing metadata defaults as restored values.
fn plugin_state_observation(facade: &DesktopFacade, args: PluginStateArgs) -> ToolResult<Value> {
    let state = if args.read_live_values {
        Some(
            facade
                .plugin_editor_state(args.instance_id)
                .map_err(runtime_error)?,
        )
    } else {
        facade
            .plugin_editor_state_if_changed(
                args.instance_id,
                args.known_revision,
                args.known_generation,
            )
            .map_err(runtime_error)?
    };
    let Some(state) = state else {
        return Ok(Value::Null);
    };
    let (backend, revision, overrides) = facade
        .committed_plugin_parameter_overrides(args.instance_id)
        .map_err(runtime_error)?;
    if revision != state.revision {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "Plug-in state changed during observation; read it again.",
        ));
    }
    // AU uses plain display values. Other backends keep committed overrides until
    // their native domain/readback contract is supported here. Never touch RT.
    let editor = if args.read_live_values && backend == float_core::PluginBackendKind::Au {
        facade
            .native_plugin_editor(args.instance_id)
            .map_err(runtime_error)?
    } else {
        None
    };
    let mut value = encode(&state)?;
    let mut reads = 0;
    let mut failed = false;
    annotate_plugin_parameters(&mut value, backend, &overrides, |id| {
        if failed || reads >= 128 {
            return None;
        }
        let editor = editor.as_ref()?;
        let id = id.parse::<u32>().ok()?;
        reads += 1;
        match editor.read_parameter(id) {
            Ok(value) if value.is_finite() => Some(value),
            _ => {
                failed = true;
                None
            }
        }
    });
    let current = facade
        .plugin_instance_revision(args.instance_id)
        .map_err(runtime_error)?;
    if !current.exists
        || current.revision.get() != state.revision
        || current.graph_generation != state.graph_generation
    {
        return Err(ToolError::new(
            ToolErrorCode::StaleDraft,
            "Plug-in state changed during observation; read it again.",
        ));
    }
    if args.read_live_values {
        value["live_values_atomic"] = json!(false);
    }
    Ok(value)
}

/// Describes live measurements and temporary controls unavailable as project Commands.
pub(crate) fn descriptions() -> Vec<AgentToolDescription> {
    vec![
        description::<Empty>(
            "recording_inputs",
            "List currently available audio and MIDI recording inputs.",
        ),
        description::<Empty>("output_devices", "List available audio output devices."),
        description::<Empty>(
            "get_runtime_state",
            "Read current project, backend, recording, plug-in health, and missing-media runtime state without exposing settings or credentials.",
        ),
        description::<Empty>(
            "query_track_meters",
            "Read live post-fader peak meters for each track.",
        ),
        description::<Empty>(
            "query_master_meter",
            "Read live master LUFS and true peak measurements.",
        ),
        description::<Empty>(
            "query_gain_reduction_meters",
            "Read live built-in dynamics gain-reduction meters.",
        ),
        description::<Empty>(
            "query_master_spectrum",
            "Read the latest live master spectrum.",
        ),
        description::<Empty>(
            "get_plugin_bus_layouts",
            "Read negotiated live plug-in input/output bus layouts.",
        ),
        description::<InstanceArgs>(
            "get_plugin_editor_meters",
            "Read live input/output level and spectrum for one plug-in instance.",
        ),
        description::<PluginStateArgs>(
            "get_plugin_editor_state",
            "Read one plug-in instance's parameters and media slots. Foreign metadata defaults are not observed values (value=null, value_source=unobserved). Set read_live_values=true for bounded non-RT AU readback; live observations are sequential, not atomic.",
        ),
        description::<PluginParameterPreviewArgs>(
            "preview_plugin_editor_parameter",
            "Audition a temporary built-in plug-in parameter value without committing it.",
        ),
        description::<TriggerNoteArgs>(
            "trigger_instrument_note",
            "Audition or release one built-in instrument note without changing the project.",
        ),
        description::<MetronomeArgs>(
            "set_metronome",
            "Set temporary transport metronome state and click volume.",
        ),
        description::<ReinstantiateArgs>(
            "reinstantiate_plugins",
            "Rebuild the active plug-in graph from committed project state.",
        ),
    ]
}

/// Whether a runtime operation is read-only or changes transient runtime state.
pub(crate) fn requires_execution(method: &str) -> Option<bool> {
    Some(match method {
        "recording_inputs"
        | "output_devices"
        | "get_runtime_state"
        | "query_track_meters"
        | "query_master_meter"
        | "query_gain_reduction_meters"
        | "query_master_spectrum"
        | "get_plugin_bus_layouts"
        | "get_plugin_editor_meters"
        | "get_plugin_editor_state" => false,
        "preview_plugin_editor_parameter"
        | "trigger_instrument_note"
        | "set_metronome"
        | "reinstantiate_plugins" => true,
        _ => return None,
    })
}

/// Dispatches a runtime operation. `None` means another Agent registry owns `method`.
pub(crate) fn call(
    facade: &DesktopFacade,
    method: &str,
    params: Value,
) -> Option<ToolResult<Value>> {
    if matches!(
        method,
        "recording_inputs"
            | "output_devices"
            | "get_runtime_state"
            | "query_track_meters"
            | "query_master_meter"
            | "query_gain_reduction_meters"
            | "query_master_spectrum"
            | "get_plugin_bus_layouts"
    ) && let Err(error) = validate_empty(&params)
    {
        return Some(Err(error));
    }
    let result = match method {
        "recording_inputs" => facade
            .recording_inputs()
            .map_err(runtime_error)
            .and_then(encode),
        "output_devices" => {
            let mut backend = CpalBackend::new();
            backend
                .enumerate_devices()
                .map_err(|_| {
                    ToolError::new(
                        ToolErrorCode::NotAvailable,
                        "Audio output device enumeration is unavailable.",
                    )
                })
                .and_then(|devices| {
                    encode(
                        devices
                            .into_iter()
                            .map(|device| OutputDevice {
                                id: device.id,
                                name: device.name,
                                is_default_output: device.is_default_output,
                                max_output_channels: device.max_output_channels,
                            })
                            .collect::<Vec<_>>(),
                    )
                })
        }
        "get_runtime_state" => facade.query_state().map_err(runtime_error).and_then(encode),
        "query_track_meters" => facade
            .query_track_meters()
            .map_err(runtime_error)
            .and_then(encode),
        "query_master_meter" => facade
            .query_master_meter()
            .map_err(runtime_error)
            .and_then(encode),
        "query_gain_reduction_meters" => facade
            .query_gain_reduction_meters()
            .map_err(runtime_error)
            .and_then(encode),
        "query_master_spectrum" => facade
            .query_master_spectrum()
            .map_err(runtime_error)
            .and_then(encode),
        "get_plugin_bus_layouts" => facade
            .query_plugin_bus_layouts()
            .map_err(runtime_error)
            .and_then(encode),
        "get_plugin_editor_meters" => decode::<InstanceArgs>(params)
            .and_then(|args| {
                facade
                    .plugin_editor_meters(args.instance_id)
                    .map_err(runtime_error)
            })
            .and_then(encode),
        "get_plugin_editor_state" => decode::<PluginStateArgs>(params)
            .and_then(|args| plugin_state_observation(facade, args)),
        "preview_plugin_editor_parameter" => {
            decode::<PluginParameterPreviewArgs>(params).and_then(|args| {
                if !args.value.is_finite() {
                    return Err(ToolError::new(
                        ToolErrorCode::Validation,
                        "Preview parameter value must be finite.",
                    ));
                }
                facade
                    .preview_plugin_editor_parameter(args.instance_id, args.param_id, args.value)
                    .map_err(runtime_error)
                    .and_then(encode)
            })
        }
        "trigger_instrument_note" => decode::<TriggerNoteArgs>(params).and_then(|args| {
            if args.note > 127 || args.velocity > 127 {
                return Err(ToolError::new(
                    ToolErrorCode::Validation,
                    "MIDI note and velocity must be in the 0–127 range.",
                ));
            }
            facade
                .trigger_instrument_note(args.instance_id, args.note, args.velocity)
                .map_err(runtime_error)
                .and_then(encode)
        }),
        "set_metronome" => decode::<MetronomeArgs>(params).and_then(|args| {
            if !args.volume.is_finite() || !(0.0..=1.0).contains(&args.volume) {
                return Err(ToolError::new(
                    ToolErrorCode::Validation,
                    "Metronome volume must be between 0 and 1.",
                ));
            }
            facade
                .set_metronome(args.enabled, args.volume)
                .map_err(runtime_error)
                .and_then(|()| encode(Value::Null))
        }),
        "reinstantiate_plugins" => decode::<ReinstantiateArgs>(params).and_then(|args| {
            facade
                .reinstantiate_plugins(args.instance_id)
                .map_err(reinstantiate_error)
                .and_then(encode)
        }),
        _ => return None,
    };
    Some(result)
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct MetronomeArgs {
    enabled: bool,
    volume: f32,
}

#[derive(Serialize)]
struct OutputDevice {
    id: String,
    name: String,
    is_default_output: bool,
    max_output_channels: Option<u16>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::facade::BackendStatusView;
    use float_core::PermissionLevel;
    use float_tools::{DraftStore, ToolApi, open_project_service};
    use std::sync::{Arc, Mutex};
    use tempfile::tempdir;

    /// The partner and MCP tools have their own error texts for the same failures.
    #[test]
    fn every_agent_tool_group_keeps_the_retryable_code() {
        let groups: [fn(crate::facade::DesktopError) -> ToolError; 5] = [
            crate::agent_music_operations::commit_error,
            crate::agent_plugin_presets::map_error,
            crate::agent_track_presets::map_error,
            crate::agent_sound_recording::map_error,
            reinstantiate_error,
        ];
        for map in groups {
            let error = map(crate::facade::DesktopError::Service(
                float_engine::EngineServiceThreadError::Service(
                    float_engine::EngineServiceError::GraphActivationNotAdmissible,
                ),
            ));
            assert_eq!(error.code(), ToolErrorCode::Busy);
        }
    }

    #[test]
    fn unobserved_au_parameter_does_not_report_a_metadata_default_as_restored_state() {
        let mut state = json!({"parameters":[{"id":"42","value":-2.0,"default_value":-2.0}]});
        annotate_plugin_parameters(
            &mut state,
            float_core::PluginBackendKind::Au,
            &Default::default(),
            |_| None,
        );
        assert!(state["parameters"][0]["value"].is_null());
        assert_eq!(state["parameters"][0]["value_source"], "unobserved");
        assert_eq!(state["parameters"][0]["default_value"], -2.0);
    }

    #[test]
    fn live_au_readback_wins_over_default_and_committed_override() {
        let mut state = json!({"parameters":[{"id":"42","value":-2.0,"default_value":-2.0}]});
        let overrides = [("42".to_owned(), -5.0)].into_iter().collect();
        annotate_plugin_parameters(
            &mut state,
            float_core::PluginBackendKind::Au,
            &overrides,
            |id| {
                assert_eq!(id, "42");
                Some(-10.0)
            },
        );
        assert_eq!(state["parameters"][0]["value"], -10.0);
        assert_eq!(state["parameters"][0]["value_source"], "live");
    }

    #[test]
    fn unreadable_foreign_parameters_keep_explicit_override_not_guessed_default() {
        let mut state = json!({"parameters":[{"id":"vst3:42","value":0.5,"default_value":0.5}]});
        let overrides = [("vst3:42".to_owned(), 0.7)].into_iter().collect();
        annotate_plugin_parameters(
            &mut state,
            float_core::PluginBackendKind::Vst3,
            &overrides,
            |_| None,
        );
        assert_eq!(state["parameters"][0]["value"], 0.7);
        assert_eq!(state["parameters"][0]["value_source"], "project_override");
    }

    #[test]
    fn registry_exposes_runtime_metrics_and_audition_controls() {
        let methods = descriptions()
            .into_iter()
            .map(|item| item.method)
            .collect::<Vec<_>>();
        for method in [
            "recording_inputs",
            "output_devices",
            "get_runtime_state",
            "query_track_meters",
            "query_master_meter",
            "query_gain_reduction_meters",
            "query_master_spectrum",
            "get_plugin_bus_layouts",
            "get_plugin_editor_state",
            "get_plugin_editor_meters",
            "set_metronome",
            "preview_plugin_editor_parameter",
            "trigger_instrument_note",
            "reinstantiate_plugins",
        ] {
            assert!(
                methods.iter().any(|registered| registered == method),
                "{method}"
            );
        }
    }

    #[test]
    fn policy_separates_observation_from_temporary_actions() {
        for method in [
            "recording_inputs",
            "output_devices",
            "get_runtime_state",
            "query_track_meters",
            "query_master_spectrum",
            "get_plugin_editor_state",
        ] {
            assert_eq!(requires_execution(method), Some(false), "{method}");
        }
        for method in [
            "set_metronome",
            "preview_plugin_editor_parameter",
            "trigger_instrument_note",
            "reinstantiate_plugins",
        ] {
            assert_eq!(requires_execution(method), Some(true), "{method}");
        }
        assert_eq!(requires_execution("apply_batch"), None);
    }

    #[test]
    fn operation_arguments_reject_unknown_fields() {
        let parsed =
            decode::<MetronomeArgs>(json!({"enabled": true, "volume": 0.3, "approve": true}));
        assert!(parsed.is_err());
        assert!(validate_empty(&json!({"ignored": true})).is_err());
        assert!(validate_empty(&json!({})).is_ok());
    }

    #[test]
    fn metronome_schema_matches_runtime_arguments_and_valid_call_executes() {
        let description = descriptions()
            .into_iter()
            .find(|item| item.method == "set_metronome")
            .expect("set_metronome is registered");
        let required = description.parameters["required"]
            .as_array()
            .unwrap_or_else(|| panic!("schema required fields: {}", description.parameters));
        assert!(required.iter().any(|field| field == "enabled"));
        assert!(required.iter().any(|field| field == "volume"));
        let properties = &description.parameters["properties"];
        assert_eq!(properties["enabled"]["type"], "boolean");
        assert_eq!(properties["volume"]["type"], "number");

        let project_dir = tempdir().unwrap();
        let (service, runtime, _) = open_project_service(
            project_dir.path().join("metronome.floatproj"),
            "agent-runtime-test",
        )
        .unwrap();
        drop(runtime);
        let api = Arc::new(ToolApi::new_with_draft_store(
            Arc::clone(&service),
            "agent-runtime-test",
            PermissionLevel::ExecuteSafe,
            None,
            DraftStore::default(),
        ));
        let facade = DesktopFacade::new(
            service,
            api,
            project_dir.path().join("metronome.floatproj"),
            "agent-runtime-test",
            None,
            Some(0),
            Arc::new(Mutex::new(BackendStatusView::default())),
        );

        assert!(
            call(
                &facade,
                "set_metronome",
                json!({"enabled": true, "volume": 0.3})
            )
            .expect("runtime operation is registered")
            .is_ok()
        );
        assert_eq!(facade.revision().unwrap(), 0);
    }
}
