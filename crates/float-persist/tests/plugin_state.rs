//! Plug-in state blob content-addressing regression tests.

use float_persist::{load_plugin_state, store_plugin_state};

#[test]
fn plugin_state_is_content_addressed_and_verified() {
    let temp = tempfile::tempdir().unwrap();
    let state = br#"{"threshold_db":-18.0,"ratio":4.0}"#;
    let first = store_plugin_state(temp.path(), state).unwrap();
    let second = store_plugin_state(temp.path(), state).unwrap();
    assert_eq!(first, second);
    assert_eq!(load_plugin_state(temp.path(), &first).unwrap(), state);

    let path = temp
        .path()
        .join(float_persist::PLUGIN_STATE_DIR)
        .join(&first.hash);
    std::fs::write(path, b"corrupt").unwrap();
    assert!(load_plugin_state(temp.path(), &first).is_err());
}
