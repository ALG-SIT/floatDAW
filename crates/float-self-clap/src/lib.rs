//! Distributable Float DSP CLAP entry.

#![deny(missing_docs)]

use std::ffi::CStr;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};

use clack_extensions::latency::{PluginLatency, PluginLatencyImpl};
use clack_extensions::params::{
    ParamDisplayWriter, ParamInfo, ParamInfoFlags, ParamInfoWriter, PluginAudioProcessorParams,
    PluginMainThreadParams, PluginParams,
};
use clack_extensions::state::{PluginState, PluginStateImpl};
use clack_plugin::entry::prelude::{
    Entry, EntryFactories, EntryLoadError, HostInfo, PluginFactoryImpl, PluginFactoryWrapper,
};
use clack_plugin::events::spaces::CoreEventSpace;
use clack_plugin::prelude::*;
use clack_plugin::utils::Cookie;
use float_dsp::{COMPRESSOR_PARAMETERS, Compressor, EQ_PARAMETERS, StereoProcessor, ThreeBandEq};
use serde::{Deserialize, Serialize};

const LOW_GAIN: ClapId = ClapId::new(0);
const MID_GAIN: ClapId = ClapId::new(1);
const MID_FREQUENCY: ClapId = ClapId::new(2);
const HIGH_GAIN: ClapId = ClapId::new(3);

/// Float's self-hosting stereo EQ.
pub struct FloatSelfClap;

impl Plugin for FloatSelfClap {
    type AudioProcessor<'a> = FloatSelfClapProcessor<'a>;
    type Shared<'a> = SharedParameters;
    type MainThread<'a> = FloatSelfClapMainThread<'a>;

    fn declare_extensions(
        builder: &mut PluginExtensions<Self>,
        _shared: Option<&Self::Shared<'_>>,
    ) {
        builder
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginLatency>();
    }
}

impl DefaultPluginFactory for FloatSelfClap {
    fn get_descriptor() -> PluginDescriptor {
        use clack_plugin::plugin::features::{AUDIO_EFFECT, STEREO};

        PluginDescriptor::new("dev.floatdaw.self-eq", "Float EQ")
            .with_vendor("Float DAW")
            .with_features([AUDIO_EFFECT, STEREO])
    }

    fn new_shared(_host: HostSharedHandle<'_>) -> Result<Self::Shared<'_>, PluginError> {
        Ok(SharedParameters::default())
    }

    fn new_main_thread<'a>(
        _host: HostMainThreadHandle<'a>,
        shared: &'a Self::Shared<'a>,
    ) -> Result<Self::MainThread<'a>, PluginError> {
        Ok(FloatSelfClapMainThread { shared })
    }
}

/// Atomic parameter storage shared by CLAP control and audio sides.
pub struct SharedParameters {
    values: [AtomicU64; 4],
}

impl Default for SharedParameters {
    fn default() -> Self {
        Self {
            values: [
                AtomicU64::new(0.0_f64.to_bits()),
                AtomicU64::new(0.0_f64.to_bits()),
                AtomicU64::new(1_000.0_f64.to_bits()),
                AtomicU64::new(0.0_f64.to_bits()),
            ],
        }
    }
}

impl PluginShared<'_> for SharedParameters {}

impl SharedParameters {
    fn get(&self, id: ClapId) -> Option<f64> {
        self.values
            .get(id.get() as usize)
            .map(|value| f64::from_bits(value.load(Ordering::Acquire)))
    }

    fn set(&self, id: ClapId, value: f64) -> bool {
        let Some(metadata) = EQ_PARAMETERS.get(id.get() as usize) else {
            return false;
        };
        if !value.is_finite() || !(metadata.min..=metadata.max).contains(&value) {
            return false;
        }
        self.values[id.get() as usize].store(value.to_bits(), Ordering::Release);
        true
    }
}

/// Main-thread implementation for parameter metadata and state.
pub struct FloatSelfClapMainThread<'a> {
    shared: &'a SharedParameters,
}

impl<'a> PluginMainThread<'a, SharedParameters> for FloatSelfClapMainThread<'a> {}

impl PluginMainThreadParams for FloatSelfClapMainThread<'_> {
    fn count(&mut self) -> u32 {
        EQ_PARAMETERS.len() as u32
    }

    fn get_info(&mut self, param_index: u32, info: &mut ParamInfoWriter) {
        let Some(metadata) = EQ_PARAMETERS.get(param_index as usize) else {
            return;
        };
        info.set(&ParamInfo {
            id: ClapId::new(param_index),
            flags: ParamInfoFlags::IS_AUTOMATABLE,
            cookie: Cookie::empty(),
            name: metadata.name.as_bytes(),
            module: b"Equalizer",
            min_value: metadata.min,
            max_value: metadata.max,
            default_value: metadata.default,
        });
    }

    fn get_value(&mut self, param_id: ClapId) -> Option<f64> {
        self.shared.get(param_id)
    }

    fn value_to_text(
        &mut self,
        param_id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        let metadata = EQ_PARAMETERS
            .get(param_id.get() as usize)
            .ok_or(std::fmt::Error)?;
        write!(writer, "{value:.2} {}", metadata.unit)
    }

    fn text_to_value(&mut self, param_id: ClapId, text: &CStr) -> Option<f64> {
        EQ_PARAMETERS.get(param_id.get() as usize)?;
        text.to_str()
            .ok()?
            .split_ascii_whitespace()
            .next()?
            .parse()
            .ok()
    }

    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        apply_events(self.shared, input);
    }
}

impl PluginStateImpl for FloatSelfClapMainThread<'_> {
    fn save(&mut self, output: &mut clack_plugin::stream::OutputStream) -> Result<(), PluginError> {
        let state = SavedState {
            low_gain_db: self.shared.get(LOW_GAIN).unwrap_or(0.0),
            mid_gain_db: self.shared.get(MID_GAIN).unwrap_or(0.0),
            mid_frequency_hz: self.shared.get(MID_FREQUENCY).unwrap_or(1_000.0),
            high_gain_db: self.shared.get(HIGH_GAIN).unwrap_or(0.0),
        };
        output.write_all(&serde_json::to_vec(&state)?)?;
        Ok(())
    }

    fn load(&mut self, input: &mut clack_plugin::stream::InputStream) -> Result<(), PluginError> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let state: SavedState = serde_json::from_slice(&bytes)?;
        if !self.shared.set(LOW_GAIN, state.low_gain_db)
            || !self.shared.set(MID_GAIN, state.mid_gain_db)
            || !self.shared.set(MID_FREQUENCY, state.mid_frequency_hz)
            || !self.shared.set(HIGH_GAIN, state.high_gain_db)
        {
            return Err(PluginError::Message("invalid Float EQ state"));
        }
        Ok(())
    }
}

impl PluginLatencyImpl for FloatSelfClapMainThread<'_> {
    fn get(&mut self) -> u32 {
        0
    }
}

#[derive(Serialize, Deserialize)]
struct SavedState {
    low_gain_db: f64,
    mid_gain_db: f64,
    mid_frequency_hz: f64,
    high_gain_db: f64,
}

/// Audio-thread processor for the self CLAP.
pub struct FloatSelfClapProcessor<'a> {
    shared: &'a SharedParameters,
    core: ThreeBandEq,
}

impl<'a> PluginAudioProcessor<'a, SharedParameters, FloatSelfClapMainThread<'a>>
    for FloatSelfClapProcessor<'a>
{
    fn activate(
        _host: HostAudioProcessorHandle<'a>,
        _main_thread: &mut FloatSelfClapMainThread<'a>,
        shared: &'a SharedParameters,
        audio_config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let mut processor = Self {
            shared,
            core: ThreeBandEq::new(audio_config.sample_rate.round().max(1.0) as u32),
        };
        processor.sync_all();
        Ok(processor)
    }

    fn process(
        &mut self,
        _process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        let mut event_index = 0;
        for mut port_pair in &mut audio {
            let Some(channel_pairs) = port_pair.channels()?.into_f32() else {
                continue;
            };
            let frames = channel_pairs.frames_count() as usize;
            let mut channels = channel_pairs.into_iter();
            let Some(mut left) = channels.next() else {
                continue;
            };
            let Some(mut right) = channels.next() else {
                continue;
            };
            for frame in 0..frames {
                while let Some(event) = events.input.get(event_index) {
                    if event.header().time() as usize > frame {
                        break;
                    }
                    if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event()
                        && let Some(param_id) = value.param_id()
                        && self.shared.set(param_id, value.value())
                    {
                        self.sync_one(param_id);
                    }
                    event_index += 1;
                }
                match (&mut left, &mut right) {
                    (
                        ChannelPair::InputOutput(left_in, left_out),
                        ChannelPair::InputOutput(right_in, right_out),
                    ) => {
                        let mut pair = [left_in[frame], right_in[frame]];
                        self.core.process_stereo(&mut pair);
                        left_out[frame] = pair[0];
                        right_out[frame] = pair[1];
                    }
                    _ => return Err(PluginError::Message("Float EQ requires stereo I/O")),
                }
            }
        }
        Ok(ProcessStatus::Continue)
    }
}

impl PluginAudioProcessorParams for FloatSelfClapProcessor<'_> {
    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        apply_events(self.shared, input);
        self.sync_all();
    }
}

impl FloatSelfClapProcessor<'_> {
    fn sync_one(&mut self, id: ClapId) {
        if let (Some(metadata), Some(value)) =
            (EQ_PARAMETERS.get(id.get() as usize), self.shared.get(id))
        {
            let _ = self.core.set_parameter(metadata.id, value);
        }
    }

    fn sync_all(&mut self) {
        for index in 0..EQ_PARAMETERS.len() {
            self.sync_one(ClapId::new(index as u32));
        }
    }
}

fn apply_events(shared: &SharedParameters, events: &InputEvents) {
    for event in events {
        if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event()
            && let Some(param_id) = value.param_id()
        {
            let _ = shared.set(param_id, value.value());
        }
    }
}

/// Float's self-hosting feed-forward compressor.
pub struct FloatSelfCompressor;

impl Plugin for FloatSelfCompressor {
    type AudioProcessor<'a> = FloatSelfCompressorProcessor<'a>;
    type Shared<'a> = SharedCompressorParameters;
    type MainThread<'a> = FloatSelfCompressorMainThread<'a>;

    fn declare_extensions(
        builder: &mut PluginExtensions<Self>,
        _shared: Option<&Self::Shared<'_>>,
    ) {
        builder
            .register::<PluginParams>()
            .register::<PluginState>()
            .register::<PluginLatency>();
    }
}

/// Atomic compressor parameter storage shared by control and audio sides.
pub struct SharedCompressorParameters {
    values: [AtomicU64; 5],
}

impl Default for SharedCompressorParameters {
    fn default() -> Self {
        Self {
            values: [
                AtomicU64::new((-18.0_f64).to_bits()),
                AtomicU64::new(4.0_f64.to_bits()),
                AtomicU64::new(10.0_f64.to_bits()),
                AtomicU64::new(100.0_f64.to_bits()),
                AtomicU64::new(0.0_f64.to_bits()),
            ],
        }
    }
}

impl PluginShared<'_> for SharedCompressorParameters {}

impl SharedCompressorParameters {
    fn get(&self, id: ClapId) -> Option<f64> {
        self.values
            .get(id.get() as usize)
            .map(|value| f64::from_bits(value.load(Ordering::Acquire)))
    }

    fn set(&self, id: ClapId, value: f64) -> bool {
        let Some(metadata) = COMPRESSOR_PARAMETERS.get(id.get() as usize) else {
            return false;
        };
        if !value.is_finite() || !(metadata.min..=metadata.max).contains(&value) {
            return false;
        }
        self.values[id.get() as usize].store(value.to_bits(), Ordering::Release);
        true
    }
}

/// Main-thread compressor parameter and state implementation.
pub struct FloatSelfCompressorMainThread<'a> {
    shared: &'a SharedCompressorParameters,
}

impl<'a> PluginMainThread<'a, SharedCompressorParameters> for FloatSelfCompressorMainThread<'a> {}

impl PluginMainThreadParams for FloatSelfCompressorMainThread<'_> {
    fn count(&mut self) -> u32 {
        COMPRESSOR_PARAMETERS.len() as u32
    }

    fn get_info(&mut self, param_index: u32, info: &mut ParamInfoWriter) {
        let Some(metadata) = COMPRESSOR_PARAMETERS.get(param_index as usize) else {
            return;
        };
        info.set(&ParamInfo {
            id: ClapId::new(param_index),
            flags: ParamInfoFlags::IS_AUTOMATABLE,
            cookie: Cookie::empty(),
            name: metadata.name.as_bytes(),
            module: b"Compressor",
            min_value: metadata.min,
            max_value: metadata.max,
            default_value: metadata.default,
        });
    }

    fn get_value(&mut self, param_id: ClapId) -> Option<f64> {
        self.shared.get(param_id)
    }

    fn value_to_text(
        &mut self,
        param_id: ClapId,
        value: f64,
        writer: &mut ParamDisplayWriter,
    ) -> std::fmt::Result {
        let metadata = COMPRESSOR_PARAMETERS
            .get(param_id.get() as usize)
            .ok_or(std::fmt::Error)?;
        write!(writer, "{value:.2} {}", metadata.unit)
    }

    fn text_to_value(&mut self, param_id: ClapId, text: &CStr) -> Option<f64> {
        COMPRESSOR_PARAMETERS.get(param_id.get() as usize)?;
        text.to_str()
            .ok()?
            .split_ascii_whitespace()
            .next()?
            .parse()
            .ok()
    }

    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        apply_compressor_events(self.shared, input);
    }
}

impl PluginStateImpl for FloatSelfCompressorMainThread<'_> {
    fn save(&mut self, output: &mut clack_plugin::stream::OutputStream) -> Result<(), PluginError> {
        let state = SavedCompressorState {
            threshold_db: self.shared.get(ClapId::new(0)).unwrap_or(-18.0),
            ratio: self.shared.get(ClapId::new(1)).unwrap_or(4.0),
            attack_ms: self.shared.get(ClapId::new(2)).unwrap_or(10.0),
            release_ms: self.shared.get(ClapId::new(3)).unwrap_or(100.0),
            makeup_gain_db: self.shared.get(ClapId::new(4)).unwrap_or(0.0),
        };
        output.write_all(&serde_json::to_vec(&state)?)?;
        Ok(())
    }

    fn load(&mut self, input: &mut clack_plugin::stream::InputStream) -> Result<(), PluginError> {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes)?;
        let state: SavedCompressorState = serde_json::from_slice(&bytes)?;
        for (index, value) in [
            state.threshold_db,
            state.ratio,
            state.attack_ms,
            state.release_ms,
            state.makeup_gain_db,
        ]
        .into_iter()
        .enumerate()
        {
            if !self.shared.set(ClapId::new(index as u32), value) {
                return Err(PluginError::Message("invalid Float compressor state"));
            }
        }
        Ok(())
    }
}

impl PluginLatencyImpl for FloatSelfCompressorMainThread<'_> {
    fn get(&mut self) -> u32 {
        0
    }
}

#[derive(Serialize, Deserialize)]
struct SavedCompressorState {
    threshold_db: f64,
    ratio: f64,
    attack_ms: f64,
    release_ms: f64,
    makeup_gain_db: f64,
}

/// Audio-thread processor for the self compressor.
pub struct FloatSelfCompressorProcessor<'a> {
    shared: &'a SharedCompressorParameters,
    core: Compressor,
}

impl<'a> PluginAudioProcessor<'a, SharedCompressorParameters, FloatSelfCompressorMainThread<'a>>
    for FloatSelfCompressorProcessor<'a>
{
    fn activate(
        _host: HostAudioProcessorHandle<'a>,
        _main_thread: &mut FloatSelfCompressorMainThread<'a>,
        shared: &'a SharedCompressorParameters,
        audio_config: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        let mut processor = Self {
            shared,
            core: Compressor::new(audio_config.sample_rate.round().max(1.0) as u32),
        };
        processor.sync_all();
        Ok(processor)
    }

    fn process(
        &mut self,
        _process: Process,
        mut audio: Audio,
        events: Events,
    ) -> Result<ProcessStatus, PluginError> {
        let mut event_index = 0;
        for mut port_pair in &mut audio {
            let Some(channel_pairs) = port_pair.channels()?.into_f32() else {
                continue;
            };
            let frames = channel_pairs.frames_count() as usize;
            let mut channels = channel_pairs.into_iter();
            let Some(mut left) = channels.next() else {
                continue;
            };
            let Some(mut right) = channels.next() else {
                continue;
            };
            for frame in 0..frames {
                while let Some(event) = events.input.get(event_index) {
                    if event.header().time() as usize > frame {
                        break;
                    }
                    if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event()
                        && let Some(param_id) = value.param_id()
                        && self.shared.set(param_id, value.value())
                    {
                        self.sync_one(param_id);
                    }
                    event_index += 1;
                }
                match (&mut left, &mut right) {
                    (
                        ChannelPair::InputOutput(left_in, left_out),
                        ChannelPair::InputOutput(right_in, right_out),
                    ) => {
                        let mut pair = [left_in[frame], right_in[frame]];
                        self.core.process_stereo(&mut pair);
                        left_out[frame] = pair[0];
                        right_out[frame] = pair[1];
                    }
                    _ => return Err(PluginError::Message("Float compressor requires stereo I/O")),
                }
            }
        }
        Ok(ProcessStatus::Continue)
    }
}

impl PluginAudioProcessorParams for FloatSelfCompressorProcessor<'_> {
    fn flush(&mut self, input: &InputEvents, _output: &mut OutputEvents) {
        apply_compressor_events(self.shared, input);
        self.sync_all();
    }
}

impl FloatSelfCompressorProcessor<'_> {
    fn sync_one(&mut self, id: ClapId) {
        if let (Some(metadata), Some(value)) = (
            COMPRESSOR_PARAMETERS.get(id.get() as usize),
            self.shared.get(id),
        ) {
            let _ = self.core.set_parameter(metadata.id, value);
        }
    }

    fn sync_all(&mut self) {
        for index in 0..COMPRESSOR_PARAMETERS.len() {
            self.sync_one(ClapId::new(index as u32));
        }
    }
}

fn apply_compressor_events(shared: &SharedCompressorParameters, events: &InputEvents) {
    for event in events {
        if let Some(CoreEventSpace::ParamValue(value)) = event.as_core_event()
            && let Some(param_id) = value.param_id()
        {
            let _ = shared.set(param_id, value.value());
        }
    }
}

struct FloatPluginFactory {
    eq: PluginDescriptor,
    compressor: PluginDescriptor,
}

impl FloatPluginFactory {
    fn new() -> Self {
        use clack_plugin::plugin::features::{AUDIO_EFFECT, STEREO};

        Self {
            eq: PluginDescriptor::new("dev.floatdaw.self-eq", "Float EQ")
                .with_vendor("Float DAW")
                .with_features([AUDIO_EFFECT, STEREO]),
            compressor: PluginDescriptor::new("dev.floatdaw.self-comp", "Float Compressor")
                .with_vendor("Float DAW")
                .with_features([AUDIO_EFFECT, STEREO]),
        }
    }
}

impl PluginFactoryImpl for FloatPluginFactory {
    fn plugin_count(&self) -> u32 {
        2
    }

    fn plugin_descriptor(&self, index: u32) -> Option<&PluginDescriptor> {
        match index {
            0 => Some(&self.eq),
            1 => Some(&self.compressor),
            _ => None,
        }
    }

    fn create_plugin<'a>(
        &'a self,
        host_info: HostInfo<'a>,
        plugin_id: &CStr,
    ) -> Option<clack_plugin::plugin::PluginInstance<'a>> {
        if plugin_id == self.eq.id().unwrap_or_default() {
            Some(clack_plugin::plugin::PluginInstance::new::<FloatSelfClap>(
                host_info,
                &self.eq,
                |_| Ok(SharedParameters::default()),
                |_, shared| Ok(FloatSelfClapMainThread { shared }),
            ))
        } else if plugin_id == self.compressor.id().unwrap_or_default() {
            Some(clack_plugin::plugin::PluginInstance::new::<
                FloatSelfCompressor,
            >(
                host_info,
                &self.compressor,
                |_| Ok(SharedCompressorParameters::default()),
                |_, shared| Ok(FloatSelfCompressorMainThread { shared }),
            ))
        } else {
            None
        }
    }
}

/// Entry exporting both Float DSP processors from one CLAP binary.
pub struct FloatPluginEntry {
    factory: PluginFactoryWrapper<FloatPluginFactory>,
}

impl Entry for FloatPluginEntry {
    fn new(_bundle_path: Option<&CStr>) -> Result<Self, EntryLoadError> {
        Ok(Self {
            factory: PluginFactoryWrapper::new(FloatPluginFactory::new()),
        })
    }

    fn declare_factories<'a>(&'a self, builder: &mut EntryFactories<'a>) {
        builder.register_factory(&self.factory);
    }
}

clack_export_entry!(FloatPluginEntry);
