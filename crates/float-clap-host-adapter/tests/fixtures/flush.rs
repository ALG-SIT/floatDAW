//! Standalone, non-shipping CLAP test plug-in; no raw ABI access.
use clack_extensions::{audio_ports::*, params::*};
use clack_plugin::{events::spaces::CoreEventSpace, prelude::*, utils::Cookie};
use std::{
    ffi::CStr,
    sync::atomic::{AtomicU64, Ordering},
};
struct Fixture;
#[derive(Default)]
struct Shared {
    value: AtomicU64,
    writes: AtomicU64,
}
struct Main<'a>(&'a Shared);
struct AudioSide<'a>(&'a Shared);
impl Plugin for Fixture {
    type AudioProcessor<'a> = AudioSide<'a>;
    type Shared<'a> = Shared;
    type MainThread<'a> = Main<'a>;
    fn declare_extensions(b: &mut PluginExtensions<Self>, _: Option<&Shared>) {
        b.register::<PluginAudioPorts>().register::<PluginParams>();
        if std::path::Path::new(env!("FLUSH_SIGNALS"))
            .join("state")
            .exists()
        {
            b.register::<clack_extensions::state::PluginState>();
        }
    }
}
impl DefaultPluginFactory for Fixture {
    fn get_descriptor() -> PluginDescriptor {
        PluginDescriptor::new("test.flush", "Flush")
            .with_features([clack_plugin::plugin::features::AUDIO_EFFECT])
    }
    fn new_shared(_: HostSharedHandle<'_>) -> Result<Shared, PluginError> {
        Ok(Shared::default())
    }
    fn new_main_thread<'a>(
        _: HostMainThreadHandle<'a>,
        s: &'a Shared,
    ) -> Result<Main<'a>, PluginError> {
        Ok(Main(s))
    }
}
impl PluginShared<'_> for Shared {}
impl<'a> PluginMainThread<'a, Shared> for Main<'a> {}
impl PluginAudioPortsImpl for Main<'_> {
    fn count(&mut self, _: bool) -> u32 {
        1
    }
    fn get(&mut self, _: u32, _: bool, w: &mut AudioPortInfoWriter) {
        w.set(&AudioPortInfo {
            id: ClapId::new(0),
            name: b"Main",
            channel_count: 2,
            flags: AudioPortFlags::IS_MAIN,
            port_type: Some(AudioPortType::STEREO),
            in_place_pair: None,
        });
    }
}
impl PluginMainThreadParams for Main<'_> {
    fn count(&mut self) -> u32 {
        3
    }
    fn get_info(&mut self, i: u32, w: &mut ParamInfoWriter) {
        w.set(&ParamInfo {
            id: ClapId::new(i + 7),
            flags: match i {
                1 => ParamInfoFlags::IS_READONLY,
                2 => ParamInfoFlags::IS_STEPPED,
                _ => ParamInfoFlags::IS_AUTOMATABLE,
            },
            cookie: Cookie::empty(),
            name: [b"Value".as_slice(), b"Writes", b"Step"][i as usize],
            module: b"",
            min_value: 0.,
            max_value: 100.,
            default_value: 0.,
        });
    }
    fn get_value(&mut self, id: ClapId) -> Option<f64> {
        Some(if id.get() == 8 {
            self.0.writes.load(Ordering::Acquire) as f64
        } else {
            let observed = f64::from_bits(self.0.value.load(Ordering::Acquire));
            // Hold the main-thread readback after taking the snapshot, not the audio worker.
            let root = std::path::Path::new(env!("FLUSH_SIGNALS"));
            if id.get() == 9
                && root.join("trace-order").exists()
                && self.0.writes.load(Ordering::Acquire) == 0
            {
                std::fs::write(root.join("before-override"), []).unwrap();
            }
            if root.join("hold").exists() {
                std::fs::write(root.join("reading"), []).unwrap();
                let start = std::time::Instant::now();
                while root.join("hold").exists() {
                    if start.elapsed() > std::time::Duration::from_secs(5) {
                        return None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            }
            observed
        })
    }
    fn value_to_text(&mut self, _: ClapId, _: f64, _: &mut ParamDisplayWriter) -> std::fmt::Result {
        Ok(())
    }
    fn text_to_value(&mut self, _: ClapId, _: &CStr) -> Option<f64> {
        None
    }
    fn flush(&mut self, _: &InputEvents, _: &mut OutputEvents) {
        panic!("unexpected main flush")
    }
}
impl clack_extensions::state::PluginStateImpl for Main<'_> {
    fn save(&mut self, output: &mut clack_plugin::stream::OutputStream) -> Result<(), PluginError> {
        use std::io::Write;
        output.write_all(&self.0.value.load(Ordering::Acquire).to_le_bytes())?;
        Ok(())
    }
    fn load(&mut self, input: &mut clack_plugin::stream::InputStream) -> Result<(), PluginError> {
        use std::io::Read;
        let mut bytes = [0; 8];
        input.read_exact(&mut bytes)?;
        self.0
            .value
            .store(u64::from_le_bytes(bytes), Ordering::Release);
        Ok(())
    }
}
impl AudioSide<'_> {
    fn apply(&self, input: &InputEvents) {
        for e in input {
            if let Some(CoreEventSpace::ParamValue(v)) = e.as_core_event() {
                self.0
                    .value
                    .store(f64::from(v.value() as f32).to_bits(), Ordering::Release);
                self.0.writes.fetch_add(1, Ordering::Release);
            }
        }
    }
}
impl PluginAudioProcessorParams for AudioSide<'_> {
    fn flush(&mut self, input: &InputEvents, _: &mut OutputEvents) {
        self.apply(input);
    }
}
impl<'a> PluginAudioProcessor<'a, Shared, Main<'a>> for AudioSide<'a> {
    fn activate(
        _: HostAudioProcessorHandle<'a>,
        _: &mut Main<'a>,
        s: &'a Shared,
        _: PluginAudioConfiguration,
    ) -> Result<Self, PluginError> {
        Ok(Self(s))
    }
    fn process(
        &mut self,
        _: Process,
        mut audio: Audio,
        e: Events,
    ) -> Result<ProcessStatus, PluginError> {
        self.apply(e.input);
        let gain = 10f32.powf(f64::from_bits(self.0.value.load(Ordering::Acquire)) as f32 / 20.);
        for mut port in &mut audio {
            if let Some(channels) = port.channels()?.into_f32() {
                for pair in channels {
                    match pair {
                        ChannelPair::InputOutput(input, output) => {
                            for (x, y) in input.iter().zip(output) {
                                *y = *x * gain;
                            }
                        }

                        _ => (),
                    }
                }
            }
        }
        Ok(ProcessStatus::Continue)
    }
}
clack_export_entry!(SinglePluginEntry<Fixture>);
