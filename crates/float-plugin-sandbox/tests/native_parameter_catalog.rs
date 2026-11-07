//! Native catalog compatibility and fail-closed admission.
use float_plugin_sandbox::SandboxParameterInfo;

#[test]
fn native_catalog_unknown_metadata_is_explicit_and_fail_closed() {
    let old = serde_json::json!({"id": 9, "name":"legacy", "step_count":0,
        "default_value":0.5,"default_plain":0.5,"unit":"", "min_plain":0.0,"max_plain":1.0});
    let info: SandboxParameterInfo = serde_json::from_value(old).unwrap();
    let roundtrip = serde_json::to_value(&info).unwrap();
    assert_eq!(roundtrip["value_domain"], "unknown");
    assert_eq!(roundtrip["native_flags"], serde_json::Value::Null);
    assert_eq!(roundtrip["automatable"], false);
    assert_eq!(roundtrip["read_only"], true);
}
