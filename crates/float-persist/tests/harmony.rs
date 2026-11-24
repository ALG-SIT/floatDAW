//! Persistence contract for project harmony (schema 13).
use float_core::*;
use float_persist::{
    LoadDecision, SCHEMA_VERSION, deserialize_project_json, load_project, save_project,
    serialize_project_json,
};
use uuid::Uuid;

fn project() -> Project {
    Project::new(
        ProjectMeta::new(
            12,
            ProjectId::from_uuid(Uuid::from_u128(99)),
            48_000,
            TempoMap::constant(48_000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![Track::new(
            TrackId::from_uuid(Uuid::from_u128(1)),
            TrackKind::Midi,
            "Keys",
        )],
        MixerState::default(),
        vec![],
    )
    .unwrap()
}

fn harmony() -> Harmony {
    let bar = 4 * TICKS_PER_QUARTER;
    Harmony {
        key_signatures: vec![KeySignature {
            id: KeySignatureId::from_uuid(Uuid::from_u128(5)),
            position: BeatTick::ZERO,
            tonic: 9,
            mode: ScaleMode::NaturalMinor,
        }],
        chords: vec![
            ChordEvent {
                id: ChordId::from_uuid(Uuid::from_u128(6)),
                start: BeatTick::ZERO,
                length: BeatTick::new(bar).unwrap(),
                symbol: ChordSymbol::new(9, ChordQuality::Minor7).unwrap(),
            },
            ChordEvent {
                id: ChordId::from_uuid(Uuid::from_u128(7)),
                start: BeatTick::new(bar).unwrap(),
                length: BeatTick::new(bar).unwrap(),
                symbol: ChordSymbol {
                    root: 7,
                    quality: ChordQuality::Dominant7,
                    tensions: vec![Tension::Nine],
                    bass: Some(11),
                },
            },
        ],
    }
}

#[test]
fn harmony_survives_save_and_load() {
    let with_harmony = project().with_harmony(harmony()).unwrap();
    let bytes = serialize_project_json(&with_harmony, ProjectRevision::new(3), "test").unwrap();
    let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(json["schema_version"], SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 13);
    assert_eq!(json["harmony"]["chords"][1]["symbol"]["bass"], 11);
    let loaded = deserialize_project_json(&bytes).unwrap();
    assert_eq!(loaded.project().harmony(), with_harmony.harmony());
    assert_eq!(loaded.project(), &{
        // Loading normalizes the schema version stored in metadata.
        let reserialized =
            serialize_project_json(loaded.project(), loaded.revision(), "test").unwrap();
        deserialize_project_json(&reserialized)
            .unwrap()
            .into_project()
    });
}

#[test]
fn projects_without_harmony_omit_the_field_and_schema_12_files_load() {
    let bytes = serialize_project_json(&project(), ProjectRevision::new(0), "test").unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert!(
        json.get("harmony").is_none(),
        "empty harmony is not written"
    );
    json["schema_version"] = 12.into();
    let loaded = deserialize_project_json(&serde_json::to_vec(&json).unwrap()).unwrap();
    assert!(loaded.project().harmony().is_empty());
}

#[test]
fn invalid_persisted_harmony_is_rejected() {
    let with_harmony = project().with_harmony(harmony()).unwrap();
    let bytes = serialize_project_json(&with_harmony, ProjectRevision::new(0), "test").unwrap();
    let mut json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    // Make the second chord start inside the first one.
    json["harmony"]["chords"][1]["start"] = 1.into();
    assert!(deserialize_project_json(&serde_json::to_vec(&json).unwrap()).is_err());
}

/// A project directory saved by the previous release (schema 12 in both
/// `project.json` and the committed manifest) must open, not enter recovery.
#[test]
fn schema_12_project_directories_load_as_current() {
    let dir = tempfile::tempdir().unwrap();
    save_project(dir.path(), &project(), ProjectRevision::new(4), "0.3.0").unwrap();

    let project_path = dir.path().join("project.json");
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&project_path).unwrap()).unwrap();
    json["schema_version"] = 12.into();
    let bytes = serde_json::to_vec_pretty(&json).unwrap();
    std::fs::write(&project_path, &bytes).unwrap();

    let manifest_path = dir.path().join("manifests").join("current.json");
    let mut manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&manifest_path).unwrap()).unwrap();
    manifest["schema_version"] = 12.into();
    manifest["project_json_hash"] = blake3::hash(&bytes).to_hex().to_string().into();
    std::fs::write(
        &manifest_path,
        serde_json::to_vec_pretty(&manifest).unwrap(),
    )
    .unwrap();

    let outcome = load_project(dir.path());
    assert_eq!(outcome.decision(), &LoadDecision::UseCurrent);
    let loaded = outcome.loaded().expect("schema 12 project loads");
    assert_eq!(loaded.revision(), ProjectRevision::new(4));
    assert_eq!(loaded.project().meta().schema_version(), SCHEMA_VERSION);
    assert!(loaded.project().harmony().is_empty());
}
