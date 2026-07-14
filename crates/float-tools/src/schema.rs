//! v3 §3.3 and v3.2 §5 command schema publication.

use float_core::{Command, CommandAvailability, CommandKind, command_capability};
use schemars::schema_for;
use serde_json::Value;

use crate::{ToolError, ToolErrorCode};

/// v3 §6 command envelope schema version.
pub const COMMAND_SCHEMA_VERSION: u32 = 12;

/// Returns the Batch-visible command schema containing no Planned commands.
pub fn published_command_schema() -> Value {
    serde_json::to_value(schema_for!(Command))
        .expect("schemars Command schema must serialize to JSON")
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
    Ok(schema)
}

fn command_variant_name(value: &Value) -> Option<&str> {
    value.get("properties")?.get("kind")?.get("const")?.as_str()
}
