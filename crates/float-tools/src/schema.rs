//! v3 §3.3 and v3.2 §5 command schema publication.

use float_core::{Command, CommandAvailability, CommandKind, command_capability};
use schemars::schema_for;
use serde_json::Value;

use crate::{ToolError, ToolErrorCode};

/// v3 §6 command envelope schema version.
pub const COMMAND_SCHEMA_VERSION: u32 = 16;

/// Returns the Batch-visible command schema containing no Planned commands.
pub fn published_command_schema() -> Value {
    let mut schema = serde_json::to_value(schema_for!(Command))
        .expect("schemars Command schema must serialize to JSON");
    constrain_track_volume_schema(&mut schema);
    schema
}

fn constrain_track_volume_schema(schema: &mut Value) {
    let Some(volume) = schema["$defs"]["TrackParam"]["oneOf"]
        .as_array_mut()
        .and_then(|variants| {
            variants
                .iter_mut()
                .find(|variant| variant["properties"]["type"]["const"] == "volume")
        })
    else {
        return;
    };
    volume["properties"]["value"] = serde_json::json!({
        "type": "number",
        "minimum": float_core::TRACK_GAIN_MIN_DB,
        "maximum": float_core::TRACK_GAIN_MAX_DB
    });
}

/// Returns one full tagged Command envelope schema for a published kind.
pub fn command_schema(kind: CommandKind) -> Result<Value, ToolError> {
    let capability = command_capability(kind);
    match capability.availability() {
        CommandAvailability::Available | CommandAvailability::ProposeOnly => {}
        CommandAvailability::Planned { phase } => {
            return Err(ToolError::not_available(kind, Some(*phase)));
        }
        CommandAvailability::Disabled { .. } => {
            return Err(ToolError::not_available(kind, None));
        }
    }

    let kind_name = serde_json::to_value(kind)
        .expect("CommandKind must serialize")
        .as_str()
        .expect("CommandKind must serialize as a string")
        .to_owned();
    let mut schema = published_command_schema();
    let variants = schema
        .get_mut("oneOf")
        .and_then(Value::as_array_mut)
        .ok_or_else(|| {
            ToolError::new(
                ToolErrorCode::Internal,
                "Generated command schema has no oneOf variants.",
            )
        })?;
    variants.retain(|variant| command_variant_name(variant) == Some(kind_name.as_str()));
    if variants.len() != 1 {
        return Err(ToolError::new(
            ToolErrorCode::Internal,
            "Generated command schema did not contain exactly one requested variant.",
        ));
    }
    if let Some(object) = schema.as_object_mut() {
        object.insert(
            "title".to_owned(),
            Value::String(format!("{kind_name}_command")),
        );
    }
    retain_referenced_definitions(&mut schema);
    Ok(schema)
}

fn collect_definition_refs(value: &Value, refs: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::Object(object) => {
            if let Some(name) = object
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|reference| reference.strip_prefix("#/$defs/"))
            {
                refs.insert(name.to_owned());
            }
            for child in object.values() {
                collect_definition_refs(child, refs);
            }
        }
        Value::Array(items) => items
            .iter()
            .for_each(|item| collect_definition_refs(item, refs)),
        _ => {}
    }
}

// A single operation must not ship the definitions for every unrelated Command.
// Follow the complete reference closure so nested/recursive schemas stay valid.
pub(crate) fn retain_referenced_definitions(schema: &mut Value) {
    let Some(object) = schema.as_object_mut() else {
        return;
    };
    let Some(Value::Object(mut definitions)) = object.remove("$defs") else {
        return;
    };
    let mut required = std::collections::BTreeSet::new();
    for value in object.values() {
        collect_definition_refs(value, &mut required);
    }
    let mut visited = std::collections::BTreeSet::new();
    while let Some(name) = required
        .iter()
        .find(|name| !visited.contains(*name))
        .cloned()
    {
        visited.insert(name.clone());
        if let Some(definition) = definitions.get(&name) {
            collect_definition_refs(definition, &mut required);
        }
    }
    definitions.retain(|name, _| required.contains(name));
    object.insert("$defs".into(), Value::Object(definitions));
}

fn command_variant_name(value: &Value) -> Option<&str> {
    value.get("properties")?.get("kind")?.get("const")?.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_published_schema_keeps_the_complete_reference_closure() {
        let all = published_command_schema();
        for variant in all["oneOf"].as_array().unwrap() {
            let Some(name) = command_variant_name(variant) else {
                continue;
            };
            let kind: CommandKind = serde_json::from_value(Value::String(name.into())).unwrap();
            let Ok(schema) = command_schema(kind) else {
                continue;
            };
            let mut referenced = std::collections::BTreeSet::new();
            collect_definition_refs(&schema, &mut referenced);
            let definitions = schema["$defs"].as_object().unwrap();
            assert_eq!(referenced, definitions.keys().cloned().collect(), "{name}");
        }
    }

    #[test]
    fn mix_command_schema_excludes_unrelated_composition_definitions() {
        let schema = command_schema(CommandKind::SetTrackParam).unwrap();
        assert!(serde_json::to_vec(&schema).unwrap().len() < 4000);
        assert!(schema["$defs"].get("MidiClipContent").is_none());
        assert!(schema["$defs"].get("SetTrackParam").is_some());
        let volume = &schema["$defs"]["TrackParam"]["oneOf"];
        let volume = volume
            .as_array()
            .unwrap()
            .iter()
            .find(|variant| variant["properties"]["type"]["const"] == "volume")
            .unwrap();
        assert_eq!(volume["properties"]["value"]["minimum"], -90.0);
        assert_eq!(volume["properties"]["value"]["maximum"], 6.0);
    }

    #[test]
    fn duplicate_tracks_schema_allows_legacy_payloads_and_optional_regions() {
        assert_eq!(COMMAND_SCHEMA_VERSION, 16);
        let schema = command_schema(CommandKind::DuplicateTracks).unwrap();
        let payload = &schema["$defs"]["DuplicateTracks"];
        assert_eq!(payload["properties"]["include_clips"]["type"], "boolean");
        let required = payload["required"].as_array().unwrap();
        assert!(!required.iter().any(|key| key == "include_clips"));
    }

    #[test]
    fn group_commands_publish_their_payloads() {
        for (kind, name, fields) in [
            (
                CommandKind::CreateTrackGroup,
                "CreateTrackGroup",
                &["bus", "name", "members"][..],
            ),
            (CommandKind::UngroupTracks, "UngroupTracks", &["bus"][..]),
            (
                CommandKind::SetTrackGroupCollapsed,
                "SetTrackGroupCollapsed",
                &["bus", "collapsed"][..],
            ),
        ] {
            let schema = command_schema(kind).unwrap();
            let required = schema["$defs"][name]["required"].as_array().unwrap();
            for field in fields {
                assert!(required.iter().any(|value| value.as_str() == Some(*field)));
            }
        }
    }
}
