//! Float Starters: the CC0 samples bundled for the built-in sampler.
//!
//! Same arrangement as the drum kit in [`crate::factory_kit`]: the files are
//! embedded rather than installed as platform resources, so a headless run,
//! which never initializes Tauri, loads exactly what the packaged app loads.
//! The media importer decodes and converts them to the project's rate like any
//! other import. `factory/instruments/PROVENANCE.md` records where each file
//! came from, how its root note was measured, and what was screened out.
//!
//! Most of these are multisampled: one instrument recorded at three pitches, so
//! no key is ever far from a root. That is what the sampler's nearest-root rule
//! (ADR-0092) exists to place.

use std::io::Write;
use std::path::PathBuf;

/// One recorded note of a bundled instrument.
pub(crate) struct FactoryZone {
    bytes: &'static [u8],
    /// MIDI note the file sounds at, measured rather than assumed.
    root_note: f64,
    /// Semitones of correction from the measured pitch to that note.
    tune: f64,
}

/// One bundled instrument, and how the sampler should play it.
pub(crate) struct FactoryInstrument {
    /// Stable identifier used by the command and by the UI.
    pub(crate) id: &'static str,
    /// English name, for logs and for the undo label.
    pub(crate) name: &'static str,
    /// Recorded notes, in zone order.
    zones: &'static [FactoryZone],
    /// Level trim that brings this instrument to the same peak as the others.
    gain_db: f64,
    /// Sampler parameters this instrument wants, beyond its zone assignments.
    parameters: &'static [(&'static str, f64)],
}

/// Envelope of a plucked or struck instrument: the sample carries the decay.
const STRUCK: &[(&str, f64)] = &[
    ("attack_ms", 0.5),
    ("sustain", 1.0),
    ("release_ms", 150.0),
    ("velocity_sensitivity", 0.85),
];

/// Envelope of a blown or sustained instrument, which the key releases.
const SUSTAINED: &[(&str, f64)] = &[
    ("attack_ms", 8.0),
    ("sustain", 1.0),
    ("release_ms", 250.0),
    ("velocity_sensitivity", 0.5),
];

/// Every starter instrument, in the order the editor offers them.
///
/// Each zone was screened to be one note held at a steady pitch — a phrase or a
/// chord would arrive transposed as a phrase or a chord, which is not what a
/// key on a keyboard should do. Root notes, tuning offsets and level trims all
/// come from measurements recorded in `factory/instruments/PROVENANCE.md`.
pub(crate) const FACTORY_INSTRUMENTS: &[FactoryInstrument] = &[
    FactoryInstrument {
        id: "piano",
        name: "Piano",
        zones: &[
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/piano_low.flac"
                ),
                root_note: 42.0,
                tune: 0.15,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/piano_mid.flac"
                ),
                root_note: 66.0,
                tune: 0.01,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/piano_high.flac"
                ),
                root_note: 90.0,
                tune: 0.07,
            },
        ],
        gain_db: -0.4,
        parameters: STRUCK,
    },
    FactoryInstrument {
        id: "nylon_guitar",
        name: "Nylon Guitar",
        zones: &[
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/nylon_low.flac"
                ),
                root_note: 40.0,
                tune: 0.01,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/nylon_mid.flac"
                ),
                root_note: 52.0,
                tune: -0.04,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/nylon_high.flac"
                ),
                root_note: 64.0,
                tune: 0.0,
            },
        ],
        gain_db: -0.3,
        parameters: STRUCK,
    },
    FactoryInstrument {
        id: "electric_guitar",
        name: "Electric Guitar",
        zones: &[
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/eguitar_low.flac"
                ),
                root_note: 45.0,
                tune: -0.02,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/eguitar_mid.flac"
                ),
                root_note: 52.0,
                tune: -0.01,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/eguitar_high.flac"
                ),
                root_note: 67.0,
                tune: 0.02,
            },
        ],
        gain_db: -0.4,
        parameters: STRUCK,
    },
    FactoryInstrument {
        id: "electric_bass",
        name: "Electric Bass",
        zones: &[
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/bass_low.flac"
                ),
                root_note: 28.0,
                tune: -0.02,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/bass_mid.flac"
                ),
                root_note: 33.0,
                tune: -0.03,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/bass_high.flac"
                ),
                root_note: 38.0,
                tune: 0.04,
            },
        ],
        gain_db: -0.3,
        parameters: STRUCK,
    },
    FactoryInstrument {
        id: "harp",
        name: "Harp",
        zones: &[
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/harp_low.flac"
                ),
                root_note: 38.0,
                tune: 0.02,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/harp_mid.flac"
                ),
                root_note: 62.0,
                tune: 0.13,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/harp_high.flac"
                ),
                root_note: 86.0,
                tune: 0.08,
            },
        ],
        gain_db: -0.4,
        parameters: STRUCK,
    },
    FactoryInstrument {
        id: "clarinet",
        name: "Clarinet",
        zones: &[
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/clarinet_low.flac"
                ),
                root_note: 50.0,
                tune: -0.06,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/clarinet_mid.flac"
                ),
                root_note: 62.0,
                tune: -0.19,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/clarinet_high.flac"
                ),
                root_note: 74.0,
                tune: -0.1,
            },
        ],
        gain_db: -0.7,
        parameters: SUSTAINED,
    },
    FactoryInstrument {
        id: "xylophone",
        name: "Xylophone",
        // A xylophone sounds an octave above its written pitch, so these
        // roots are an octave above the note each file is named for.
        zones: &[
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/xylophone_low.flac"
                ),
                root_note: 72.0,
                tune: -0.14,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/xylophone_mid.flac"
                ),
                root_note: 84.0,
                tune: -0.14,
            },
            FactoryZone {
                bytes: include_bytes!(
                    "../../../apps/desktop/src-tauri/factory/instruments/xylophone_high.flac"
                ),
                root_note: 96.0,
                tune: -0.16,
            },
        ],
        gain_db: -0.2,
        parameters: STRUCK,
    },
    FactoryInstrument {
        id: "drone",
        name: "Drone",
        zones: &[FactoryZone {
            bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/instruments/drone.flac"),
            root_note: 48.0,
            tune: -0.16,
        }],
        gain_db: 5.8,
        parameters: SUSTAINED,
    },
];

/// Names a MIDI note the way the editor spells it, so a loaded zone reads as
/// "Piano F#2" rather than as whatever the staging file happened to be called.
fn note_name(note: f64) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let note = note.round().clamp(0.0, 127.0) as i32;
    format!("{}{}", NAMES[(note % 12) as usize], note / 12 - 1)
}

/// Returns the starter instrument with this identifier.
pub(crate) fn factory_instrument(id: &str) -> Option<&'static FactoryInstrument> {
    FACTORY_INSTRUMENTS
        .iter()
        .find(|instrument| instrument.id == id)
}

/// One bundled instrument written to a temporary directory for import.
///
/// The directory is removed when this is dropped: the importer has by then
/// copied the file into the project package, so nothing needs to outlive it.
pub struct StagedFactoryInstrument {
    /// Held only so its `Drop` removes the directory when staging goes out of scope.
    _directory: tempfile::TempDir,
    assignments: Vec<(u32, PathBuf)>,
    parameters: Vec<(String, f64)>,
    clear_slots: Vec<u32>,
    label: String,
}

impl StagedFactoryInstrument {
    /// Returns the slot-to-file assignments to hand to the import facade.
    pub fn assignments(&self) -> &[(u32, PathBuf)] {
        &self.assignments
    }

    /// Returns the sampler parameters this instrument sets in the same batch.
    pub fn parameters(&self) -> &[(String, f64)] {
        &self.parameters
    }

    /// Returns the zones this instrument does not use, which it empties.
    pub fn clear_slots(&self) -> &[u32] {
        &self.clear_slots
    }

    /// Returns the undo label for the whole load.
    pub fn label(&self) -> &str {
        &self.label
    }
}

/// Writes one bundled instrument to a temporary directory.
///
/// The returned plan replaces the sampler: its zones play the instrument's
/// notes, and every other zone is emptied, so loading a starter instrument
/// never leaves half of a previous one behind. It is one batch, and therefore
/// one undo step.
pub fn stage_factory_instrument(id: &str) -> std::io::Result<StagedFactoryInstrument> {
    let Some(instrument) = factory_instrument(id) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("unknown factory instrument: {id}"),
        ));
    };
    let directory = tempfile::tempdir()?;
    let mut assignments = Vec::with_capacity(instrument.zones.len());
    let mut parameters = Vec::new();

    for (slot, zone) in instrument.zones.iter().enumerate() {
        // The importer keeps the file's name for display, so the staged name
        // is what the person will see on the zone.
        let path = directory.path().join(format!(
            "{} {}.flac",
            instrument.name,
            note_name(zone.root_note)
        ));
        let mut file = std::fs::File::create(&path)?;
        file.write_all(zone.bytes)?;
        file.sync_all()?;
        assignments.push((slot as u32, path));

        let prefix = float_dsp::sampler_zone_parameter_prefix(slot).unwrap_or("zone1");
        // Every zone is put back to a known placement, so a starter instrument
        // sounds the same however the zones were left before it was loaded. The
        // roots are what divides the keyboard between them.
        parameters.extend([
            (format!("{prefix}_root_note"), zone.root_note),
            (format!("{prefix}_tune"), zone.tune),
            (format!("{prefix}_low_note"), 0.0),
            (format!("{prefix}_high_note"), 127.0),
            (format!("{prefix}_gain_db"), instrument.gain_db),
            (format!("{prefix}_pan"), 0.0),
            (format!("{prefix}_loop"), 0.0),
        ]);
    }
    parameters.extend(
        instrument
            .parameters
            .iter()
            .map(|(id, value)| ((*id).to_owned(), *value)),
    );

    Ok(StagedFactoryInstrument {
        _directory: directory,
        assignments,
        parameters,
        clear_slots: (instrument.zones.len() as u32..float_dsp::SAMPLER_ZONE_COUNT as u32)
            .collect(),
        label: format!("Load {}", instrument.name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Identifiers, in the order the editor offers them.
    fn ids() -> Vec<&'static str> {
        FACTORY_INSTRUMENTS
            .iter()
            .map(|instrument| instrument.id)
            .collect()
    }

    #[test]
    fn every_bundled_instrument_imports_and_maps_zones_the_sampler_understands() {
        let ids = ids();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        let unique = sorted.len();
        sorted.dedup();
        assert_eq!(sorted.len(), unique, "two instruments share an identifier");

        let project = tempfile::tempdir().expect("project directory");
        let importer = float_media::MediaImportService::new(project.path(), 48_000);
        for id in ids {
            let instrument = factory_instrument(id).expect("listed instruments resolve");
            assert!(
                !instrument.zones.is_empty()
                    && instrument.zones.len() <= float_dsp::SAMPLER_ZONE_COUNT
            );
            // Two zones on the same root would leave one of them unreachable,
            // because the nearest-root rule gives every tie to the lower zone.
            let mut roots: Vec<i64> = instrument
                .zones
                .iter()
                .map(|zone| zone.root_note as i64)
                .collect();
            roots.sort_unstable();
            let unique = roots.len();
            roots.dedup();
            assert_eq!(roots.len(), unique, "{id} repeats a root note");

            let staged = stage_factory_instrument(id).expect("staging the instrument");
            assert_eq!(staged.assignments().len(), instrument.zones.len());
            assert_eq!(
                staged.clear_slots().len(),
                float_dsp::SAMPLER_ZONE_COUNT - instrument.zones.len()
            );
            assert!(!staged.clear_slots().contains(&0));

            for (parameter, value) in staged.parameters() {
                let metadata = float_core::builtin_effect_parameters("float.sampler")
                    .expect("the sampler has a catalog")
                    .iter()
                    .find(|entry| entry.id == parameter)
                    .unwrap_or_else(|| panic!("{id} sets unknown parameter {parameter}"));
                assert!(
                    (metadata.min..=metadata.max).contains(value),
                    "{id} sets {parameter} to {value}, outside its range"
                );
            }

            for (_, path) in staged.assignments() {
                let media = importer
                    .import_wav(path, float_core::MediaId::from_uuid(uuid::Uuid::new_v4()))
                    .unwrap_or_else(|error| panic!("{id}: {path:?} failed to import: {error}"));
                assert!(media.buffer().frames() > 0, "{path:?} decoded to nothing");
                // A sampler zone reads a resident buffer; a streaming proxy
                // could under-run under the audio callback and is not eligible.
                assert!(media.buffer().is_resident());
            }
        }
    }

    #[test]
    fn a_staged_zone_is_named_after_the_instrument_and_the_note_it_plays() {
        let staged = stage_factory_instrument("piano").expect("staging the piano");
        let names: Vec<String> = staged
            .assignments()
            .iter()
            .map(|(_, path)| {
                path.file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        assert_eq!(names, ["Piano F#2", "Piano F#4", "Piano F#6"]);
    }

    #[test]
    fn an_unknown_instrument_is_refused_rather_than_staged_empty() {
        assert!(stage_factory_instrument("no_such_instrument").is_err());
    }

    /// The editor offers these by identifier, so a rename on one side alone
    /// would leave a button that loads nothing.
    #[test]
    fn the_sampler_editor_offers_exactly_these_instruments() {
        let editor = include_str!("../../../apps/desktop/src/components/devices/SamplerDevice.tsx");
        let offered: Vec<&str> = editor
            .lines()
            .filter(|line| line.contains("label: \"sampler.instrument."))
            .filter_map(|line| line.trim().strip_prefix("{ id: \""))
            .filter_map(|line| line.split('"').next())
            .collect();
        assert_eq!(offered, ids(), "the editor's starter list has drifted");
    }
}
