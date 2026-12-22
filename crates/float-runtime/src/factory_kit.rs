//! Float Kit: the CC0 drum samples bundled with the application.
//!
//! The files are embedded rather than installed as platform resources so that a
//! headless run, which never initializes Tauri, loads exactly what the packaged
//! app loads. They are the unmodified CC0 originals, which the media importer
//! decodes and converts to the project's rate like any other import.
//! `factory/drums/PROVENANCE.md` records where they came from.

use std::io::Write;
use std::path::PathBuf;

/// One bundled sample and the drum pad it belongs to.
struct FactorySample {
    /// Pad slot in `float.drums` order.
    slot: u32,
    name: &'static str,
    bytes: &'static [u8],
}

const FACTORY_DRUMS: &[FactorySample] = &[
    FactorySample {
        slot: 0,
        name: "kick",
        bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/drums/kick.flac"),
    },
    FactorySample {
        slot: 1,
        name: "snare",
        bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/drums/snare.flac"),
    },
    // Slot 2 is the clap: the CC0 library has none, so that pad keeps its
    // synthetic voice and the kit mixes samples with synthesis.
    FactorySample {
        slot: 3,
        name: "closed_hat",
        bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/drums/closed_hat.flac"),
    },
    FactorySample {
        slot: 4,
        name: "open_hat",
        bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/drums/open_hat.flac"),
    },
    FactorySample {
        slot: 5,
        name: "low_tom",
        bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/drums/low_tom.flac"),
    },
    FactorySample {
        slot: 6,
        name: "mid_tom",
        bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/drums/mid_tom.flac"),
    },
    FactorySample {
        slot: 7,
        name: "high_tom",
        bytes: include_bytes!("../../../apps/desktop/src-tauri/factory/drums/high_tom.flac"),
    },
];

/// Bundled samples written to a temporary directory for import.
///
/// The directory is removed when this is dropped: the importer has by then
/// copied every file into the project package, so nothing needs to outlive it.
pub struct StagedFactoryKit {
    /// Held only so its `Drop` removes the directory when staging goes out of scope.
    _directory: tempfile::TempDir,
    assignments: Vec<(u32, PathBuf)>,
}

impl StagedFactoryKit {
    /// Returns the slot-to-file assignments to hand to the import facade.
    pub fn assignments(&self) -> &[(u32, PathBuf)] {
        &self.assignments
    }
}

/// Writes the bundled drum kit to a temporary directory.
pub fn stage_drum_kit() -> std::io::Result<StagedFactoryKit> {
    let directory = tempfile::tempdir()?;
    let mut assignments = Vec::with_capacity(FACTORY_DRUMS.len());
    for sample in FACTORY_DRUMS {
        let path = directory.path().join(format!("{}.flac", sample.name));
        let mut file = std::fs::File::create(&path)?;
        file.write_all(sample.bytes)?;
        file.sync_all()?;
        assignments.push((sample.slot, path));
    }
    Ok(StagedFactoryKit {
        _directory: directory,
        assignments,
    })
}

/// Returns the parameter values a newly loaded sample wants, for this plug-in.
///
/// Only the drum kit needs any: a pad's decay and tone describe its synthetic
/// voice, so a loaded sample has to open them. A sampler zone's controls mean
/// the same thing whether or not the zone holds a sample, so loading one
/// changes nothing but the assignment.
pub(crate) fn sample_loaded_parameters(plugin_id: &str, slot: u32) -> Vec<(String, f64)> {
    match plugin_id {
        "float.drums" => neutral_pad_parameters(slot),
        _ => Vec::new(),
    }
}

/// Returns the parameter values an emptied slot wants, for this plug-in.
pub(crate) fn sample_cleared_parameters(plugin_id: &str, slot: u32) -> Vec<(String, f64)> {
    match plugin_id {
        "float.drums" => synthetic_pad_parameters(slot),
        _ => Vec::new(),
    }
}

/// Returns the parameter values that make a pad play its sample unaltered.
///
/// A loaded sample should sound like the file: the envelope is opened fully and
/// the tilt is centred, so the pad adds nothing of its own until the user asks.
fn neutral_pad_parameters(slot: u32) -> Vec<(String, f64)> {
    let Some(prefix) = float_dsp::drum_pad_parameter_prefix(slot as usize) else {
        return Vec::new();
    };
    vec![
        (format!("{prefix}_decay_ms"), float_dsp::DRUM_DECAY_FULL_MS),
        (format!("{prefix}_tone"), 0.5),
        (format!("{prefix}_tune"), 0.0),
    ]
}

/// Returns the parameter values that restore a pad's synthetic character.
///
/// Clearing a sample has to put the pad back where it started, not leave it on
/// the neutral settings a loaded sample wanted.
fn synthetic_pad_parameters(slot: u32) -> Vec<(String, f64)> {
    let Some(prefix) = float_dsp::drum_pad_parameter_prefix(slot as usize) else {
        return Vec::new();
    };
    ["decay_ms", "tone", "tune"]
        .into_iter()
        .filter_map(|field| {
            let id = format!("{prefix}_{field}");
            float_dsp::drum_parameter_default(&id).map(|value| (id, value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_bundled_sample_is_a_readable_wav_on_a_distinct_pad() {
        let staged = stage_drum_kit().expect("staging the kit");
        let mut slots: Vec<u32> = staged.assignments().iter().map(|(slot, _)| *slot).collect();
        assert_eq!(slots.len(), FACTORY_DRUMS.len());
        slots.sort_unstable();
        let unique = slots.len();
        slots.dedup();
        assert_eq!(slots.len(), unique, "two samples claim the same pad");
        assert!(
            slots
                .iter()
                .all(|slot| (*slot as usize) < float_dsp::DRUM_PAD_COUNT)
        );
        // The clap keeps its synthetic voice, which is what makes the kit a
        // demonstration of mixing samples and synthesis.
        assert!(!slots.contains(&2));

        let project = tempfile::tempdir().expect("project directory");
        let importer = float_media::MediaImportService::new(project.path(), 48_000);
        for (slot, path) in staged.assignments() {
            let media = importer
                .import_wav(path, float_core::MediaId::from_uuid(uuid::Uuid::new_v4()))
                .expect("bundled sample imports");
            assert!(media.buffer().frames() > 0, "{path:?} decoded to nothing");
            assert!(media.buffer().is_resident());
            assert!(!sample_loaded_parameters("float.drums", *slot).is_empty());
            // Every other instrument keeps its own controls when a sample arrives.
            assert!(sample_loaded_parameters("float.sampler", *slot).is_empty());
            assert!(sample_cleared_parameters("float.sampler", *slot).is_empty());
            // Clearing must restore the pad, so the synthetic defaults have to
            // cover every parameter the neutral set changed.
            assert_eq!(
                neutral_pad_parameters(*slot).len(),
                synthetic_pad_parameters(*slot).len()
            );
        }
    }
}
