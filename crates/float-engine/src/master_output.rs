//! Mapping of the stereo master signal to physical output channels.

use serde::{Deserialize, Serialize};

/// Number of master channels sent to the device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MasterOutputMode {
    /// Send left and right to consecutive channels.
    #[default]
    Stereo,
    /// Send the arithmetic mean of left and right to one channel.
    Mono,
}

/// Physical channel assignment. Channel numbers start at one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasterOutputMapping {
    /// Stereo pair or single mono channel.
    pub mode: MasterOutputMode,
    /// First physical output channel, starting at one.
    pub first_channel: u16,
}

impl Default for MasterOutputMapping {
    fn default() -> Self {
        Self {
            mode: MasterOutputMode::Stereo,
            first_channel: 1,
        }
    }
}

impl MasterOutputMapping {
    /// Last physical channel required, or None for an invalid assignment.
    pub fn required_channels(self) -> Option<u16> {
        if self.first_channel == 0 {
            return None;
        }
        match self.mode {
            MasterOutputMode::Stereo => self.first_channel.checked_add(1),
            MasterOutputMode::Mono => Some(self.first_channel),
        }
    }
}

/// Map stereo frames into a device buffer without allocating; unused samples are silent.
pub fn map_master_output(
    input: &[f32],
    output: &mut [f32],
    channels: u16,
    mapping: MasterOutputMapping,
) {
    output.fill(0.0);
    if channels == 0
        || mapping
            .required_channels()
            .is_none_or(|required| required > channels)
    {
        return;
    }
    let first = usize::from(mapping.first_channel - 1);
    for (source, frame) in input
        .chunks_exact(2)
        .zip(output.chunks_exact_mut(usize::from(channels)))
    {
        match mapping.mode {
            MasterOutputMode::Stereo => {
                frame[first] = source[0];
                frame[first + 1] = source[1];
            }
            MasterOutputMode::Mono => frame[first] = (source[0] + source[1]) * 0.5,
        }
    }
}
