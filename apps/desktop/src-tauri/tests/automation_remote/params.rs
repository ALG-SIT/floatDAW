//! Socket-free tests of the parsers used directly by Automation RPC dispatch.
use super::*;

#[test]
fn duplicate_aliases_reject_conflicts_even_when_both_values_are_valid() {
    let a = Uuid::from_u128(1);
    let b = Uuid::from_u128(2);
    for params in [
        json!({"track_ids":[a],"trackIds":[b],"base_revision":42}),
        json!({"track_ids":[a],"base_revision":42,"baseRevision":43}),
        json!({"track_ids":[a],"base_revision":42,"include_clips":true,"includeClips":false}),
    ] {
        let error = duplicate_tracks_params(&params).unwrap_err();
        assert!(error.message.contains("conflicting"), "{error:?}");
    }
}

#[test]
fn duplicate_tracks_include_clips_requires_a_boolean_in_either_spelling() {
    let id = Uuid::from_u128(1);
    for key in ["include_clips", "includeClips"] {
        let mut params = json!({"track_ids":[id],"base_revision":1});
        for value in [true, false] {
            params[key] = json!(value);
            assert_eq!(duplicate_tracks_params(&params).unwrap().2, value);
        }
        for invalid in [json!(null), json!(1), json!("true")] {
            params[key] = invalid;
            assert!(duplicate_tracks_params(&params).is_err());
        }
    }
}

#[test]
fn duplicate_revision_is_strict_and_aliases_accept_identical_values() {
    let id = Uuid::from_u128(1);
    for params in [
        json!({"track_ids":[id],"base_revision":u64::MAX}),
        json!({"trackIds":[id],"baseRevision":u64::MAX}),
        json!({"track_ids":[id],"trackIds":[id],"base_revision":u64::MAX,"baseRevision":u64::MAX}),
    ] {
        let (tracks, revision, include_clips) = duplicate_tracks_params(&params).unwrap();
        assert!(!include_clips);
        assert_eq!(tracks, vec![TrackId::from_uuid(id)]);
        assert_eq!(revision, u64::MAX);
    }
    for value in [
        json!(null),
        json!("42"),
        json!(-1),
        json!(42.0),
        json!(42.5),
        json!(true),
        serde_json::from_str("18446744073709551616").unwrap(),
    ] {
        for field in ["base_revision", "baseRevision"] {
            let mut params = json!({"track_ids":[id]});
            params[field] = value.clone();
            assert!(duplicate_tracks_params(&params).is_err(), "{params}");
        }
    }
}

#[test]
fn history_decisions_and_revisions_are_strict_without_changing_legacy_omission() {
    assert_eq!(history_move_params(&json!({})).unwrap(), (false, None));
    assert!(history_move_params(&json!({"approve":true})).is_err());
    assert_eq!(
        history_move_params(&json!({"approve":false,"base_revision":0})).unwrap(),
        (false, Some(0))
    );
    assert_eq!(
        history_move_params(&json!({"approve":true,"base_revision":u64::MAX})).unwrap(),
        (true, Some(u64::MAX))
    );
    for approve in [json!(null), json!("true"), json!(1), json!({}), json!([])] {
        assert!(history_move_params(&json!({"approve":approve})).is_err());
    }
    for revision in [
        json!(null),
        json!("42"),
        json!(-1),
        json!(42.0),
        json!(42.5),
        json!(true),
        serde_json::from_str("18446744073709551616").unwrap(),
    ] {
        assert!(history_move_params(&json!({"approve":true,"base_revision":revision})).is_err());
    }
    assert_eq!(
        method_params()["confirm_destructive"],
        json!(["batch", "approve", "source?", "action_id?", "base_revision"])
    );
    for method in ["undo", "redo"] {
        assert!(METHODS.contains(&method));
        assert_eq!(
            method_params()[method],
            json!(["approve?", "base_revision?"])
        );
    }
}
