//! Physical-model instruments and their reusable DSP primitives.
pub mod core;
pub mod modal;
pub mod oversample;
pub mod voice;
// Explicit declarations let cargo fmt discover every instrument module.
pub mod brass;
pub mod epiano;
pub mod mallets;
pub mod piano;
pub mod pluck;
pub mod strings;
pub mod winds;

use crate::{ParameterMetadata, StereoProcessor};

/// A registered physical instrument and its static metadata.
pub struct PhysicalRegistration {
    /// Stable built-in identifier.
    pub id: &'static str,
    /// User-visible name.
    pub name: &'static str,
    /// Stable parameter metadata.
    pub parameters: &'static [ParameterMetadata],
    /// Maximum simultaneous voices.
    pub polyphony: usize,
    /// Constructs the instrument outside the audio callback.
    pub constructor: fn(u32) -> Box<dyn PhysicalModel>,
}
/// Interface implemented by each physical model family.
pub trait PhysicalModel: Send {
    /// Set a parameter.
    fn set_parameter(&mut self, id: &str, value: f64) -> bool;
    /// Read a parameter.
    fn parameter(&self, id: &str) -> Option<f64>;
    /// Start a scoped note.
    fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8);
    /// Release a scoped note.
    fn note_off_scoped(&mut self, note: u8, scope: u8);
    /// Apply a scoped MIDI controller.
    fn control_change_scoped(&mut self, controller: u8, value: u8, scope: u8);
    /// Apply 14-bit pitch bend.
    fn pitch_bend(&mut self, value: u16);
    /// Set bend range in semitones.
    fn set_pitch_bend_range(&mut self, value: u8);
    /// Apply channel pressure.
    fn channel_pressure(&mut self, value: u8);
    /// Whether an audition-scope (16–31) voice or release tail is active.
    fn has_live_notes(&self) -> bool;
    /// Clear all signal state.
    fn reset(&mut self);
    /// Add one stereo frame.
    fn process_frame(&mut self, left: &mut f32, right: &mut f32);
}
macro_rules! instruments {
    ($( $module:ident, $type:ident, $id:literal, $name:literal, $polyphony:expr; )+) => {
        /// The complete catalog of implemented physical instruments.
        pub static REGISTRY: &[PhysicalRegistration] = &[$(PhysicalRegistration {
            id: $id, name: $name, parameters: $module::PARAMETERS,
            polyphony: $polyphony, constructor: |rate| Box::new($module::$type::new(rate)),
        }),+];
    };
}
instruments! {
    piano, Piano, "float.piano", "Float Piano", 48;
    epiano, Epiano, "float.epiano", "Float Electric Piano", 32;
    pluck, Pluck, "float.pluck", "Float Pluck", 16;
    strings, Strings, "float.strings", "Float Bowed Strings", 8;
    winds, Winds, "float.winds", "Float Winds", 4;
    brass, Brass, "float.brass", "Float Brass", 4;
    mallets, Mallets, "float.mallets", "Float Mallets", 24;
}
/// Returns the registration for an implemented instrument.
pub fn registration(id: &str) -> Option<&'static PhysicalRegistration> {
    REGISTRY.iter().find(|r| r.id == id)
}
/// Returns the MIDI note bounds of the modelled acoustic keyboard, when defined.
pub fn note_range(id: &str) -> Option<[u8; 2]> {
    (id == "float.piano").then_some(piano::NOTE_RANGE)
}

/// Runtime dispatch for any registered physical instrument.
pub struct PhysicalInstrument {
    registration: &'static PhysicalRegistration,
    model: Box<dyn PhysicalModel>,
}
impl PhysicalInstrument {
    /// Creates a registered instrument, or returns `None` for an unknown identifier.
    pub fn new(id: &str, sample_rate: u32) -> Option<Self> {
        let registration = registration(id)?;
        Some(Self {
            registration,
            model: (registration.constructor)(sample_rate),
        })
    }
    /// Returns the registration used to construct this instrument.
    pub fn registration(&self) -> &'static PhysicalRegistration {
        self.registration
    }
    /// Sets a parameter.
    pub fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        self.model.set_parameter(id, value)
    }
    /// Reads a parameter.
    pub fn parameter(&self, id: &str) -> Option<f64> {
        self.model.parameter(id)
    }
    /// Starts a note in scope zero.
    pub fn note_on(&mut self, note: u8, velocity: u8) {
        self.note_on_scoped(note, velocity, 0);
    }
    /// Starts a scoped note.
    pub fn note_on_scoped(&mut self, note: u8, velocity: u8, scope: u8) {
        self.model.note_on_scoped(note, velocity, scope);
    }
    /// Releases a note in scope zero.
    pub fn note_off(&mut self, note: u8) {
        self.note_off_scoped(note, 0);
    }
    /// Releases a scoped note.
    pub fn note_off_scoped(&mut self, note: u8, scope: u8) {
        self.model.note_off_scoped(note, scope);
    }
    /// Sends a controller in scope zero.
    pub fn control_change(&mut self, c: u8, v: u8) {
        self.control_change_scoped(c, v, 0);
    }
    /// Sends a scoped controller.
    pub fn control_change_scoped(&mut self, c: u8, v: u8, s: u8) {
        self.model.control_change_scoped(c, v, s);
    }
    /// Sets the 14-bit pitch bend.
    pub fn pitch_bend(&mut self, value: u16) {
        self.model.pitch_bend(value);
    }
    /// Sets the bend range in semitones.
    pub fn set_pitch_bend_range(&mut self, value: u8) {
        self.model.set_pitch_bend_range(value);
    }
    /// Sends channel pressure.
    pub fn channel_pressure(&mut self, value: u8) {
        self.model.channel_pressure(value);
    }
    /// Returns whether an audition-scope (16–31) voice or release tail is active.
    pub fn has_live_notes(&self) -> bool {
        self.model.has_live_notes()
    }
    /// Clears all voices and resonators.
    pub fn reset(&mut self) {
        self.model.reset();
    }
    /// Adds one frame to the supplied stereo samples.
    pub fn process_frame(&mut self, left: &mut f32, right: &mut f32) {
        self.model.process_frame(left, right);
    }
}
impl StereoProcessor for PhysicalInstrument {
    fn parameters(&self) -> &'static [ParameterMetadata] {
        self.registration.parameters
    }
    fn set_parameter(&mut self, id: &str, value: f64) -> bool {
        self.set_parameter(id, value)
    }
    fn parameter(&self, id: &str) -> Option<f64> {
        self.parameter(id)
    }
    fn process_stereo(&mut self, samples: &mut [f32]) {
        for frame in samples.chunks_exact_mut(2) {
            let (l, r) = frame.split_at_mut(1);
            self.process_frame(&mut l[0], &mut r[0]);
        }
    }
    fn reset(&mut self) {
        self.reset();
    }
}
