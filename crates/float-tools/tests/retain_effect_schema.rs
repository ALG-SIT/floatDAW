//! RemoveEffect is one destructive typed command in every published tool envelope.
use float_core::*;
use float_tools::{BatchInput, ProposeCommandsInput, command_schema, published_command_schema};
use schemars::schema_for;

#[test]
fn remove_effect_schema_is_published_by_core_tool_and_mcp_envelopes() {
    let command = command_schema(CommandKind::RemoveEffect).unwrap();
    assert_eq!(command["oneOf"].as_array().unwrap().len(), 1);
    assert_eq!(
        command["oneOf"][0]["properties"]["kind"]["const"],
        "remove_effect"
    );
    let required = command["$defs"]["RemoveEffect"]["required"]
        .as_array()
        .unwrap();
    assert_eq!(required.len(), 2);
    assert!(required.contains(&serde_json::json!("track")));
    assert!(required.contains(&serde_json::json!("instance")));
    for schema in [
        published_command_schema(),
        serde_json::to_value(schema_for!(ProposeCommandsInput)).unwrap(),
        serde_json::to_value(schema_for!(BatchInput)).unwrap(),
    ] {
        let encoded = serde_json::to_string(&schema).unwrap();
        assert!(encoded.contains("remove_effect"));
        assert!(encoded.contains("RemoveEffect"));
        assert!(
            encoded.contains("replace_plugin_chain"),
            "full replacement must remain published"
        );
    }
    assert_eq!(
        command_capability(CommandKind::RemoveEffect).permission_class(),
        PermissionClass::Destructive
    );
}
