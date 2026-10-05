//! The `.floatproj` document type must describe the single-file container (ADR 0108).

#[test]
fn floatproj_uti_is_a_flat_document_not_a_package() {
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../tauri.conf.json")).expect("tauri.conf.json");
    let types = config["bundle"]["fileAssociations"]
        .as_array()
        .expect("file associations");
    let project = types
        .iter()
        .find(|entry| entry["ext"] == serde_json::json!(["floatproj"]))
        .expect("floatproj association");
    let conforms: Vec<&str> = project["exportedType"]["conformsTo"]
        .as_array()
        .expect("conformsTo")
        .iter()
        .filter_map(|value| value.as_str())
        .collect();
    assert!(
        !conforms.contains(&"com.apple.package"),
        "a package UTI makes Finder treat the flat container file oddly: {conforms:?}"
    );
    assert!(conforms.contains(&"public.data"), "{conforms:?}");
    assert!(
        !conforms.contains(&"public.zip-archive"),
        "zip conformance lets Safari/Archive Utility auto-expand downloaded projects"
    );
}
