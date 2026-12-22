use super::*;
use float_clap_host_adapter::child::{
    ChildClapInstance, ChildClapProcessor, Input, Layout, Port, Stopped,
};

fn buses(ports: &[Port], direction: SandboxBusDirection) -> Vec<SandboxBusDescriptor> {
    ports
        .iter()
        .enumerate()
        .map(|(i, p)| SandboxBusDescriptor {
            index: i as u32,
            direction,
            role: if p.main {
                SandboxBusRole::Main
            } else if direction == SandboxBusDirection::Input {
                SandboxBusRole::Sidechain
            } else {
                SandboxBusRole::Auxiliary
            },
            channels: p.channels as u32,
            active: true,
            name: format!("CLAP {}", p.id),
        })
        .collect()
}
fn manifest(layout: &Layout, id: &str, frames: usize) -> ClapReady {
    ClapReady {
        backend: "clap".into(),
        clap_id: id.into(),
        ready: ReadyMessage {
            latency: layout.latency,
            parameters: layout
                .params
                .iter()
                .map(|p| SandboxParameterInfo {
                    value_domain: SandboxParameterDomain::Plain,
                    native_flags: None,
                    automatable: p.automatable && !p.readonly,
                    read_only: p.readonly,
                    can_ramp: false,
                    id: p.id,
                    name: p.name.clone(),
                    step_count: if p.stepped { (p.max - p.min) as i32 } else { 0 },
                    default_value: p.default,
                    default_plain: p.default,
                    unit: String::new(),
                    min_plain: p.min,
                    max_plain: p.max,
                })
                .collect(),
            bus_inputs: buses(&layout.inputs, SandboxBusDirection::Input),
            bus_outputs: buses(&layout.outputs, SandboxBusDirection::Output),
            accepts_midi: !layout.note_inputs.is_empty(),
            is_instrument: !layout.inputs.iter().any(|p| p.main),
            offline_rendering_enabled: None,
            ipc_v2: Some(protocol_v2::IpcHandshake::current(frames as u32)),
            subspan_qualification: SubspanQualification::default(),
        },
    }
}
/// Runs one external CLAP on the helper's main thread and isolated audio worker.
pub fn run_clap_audio_child_with_options(
    path: &str,
    bundle: &str,
    id: &str,
    options: SandboxPrepareOptions,
) -> Result<(), SandboxError> {
    #[cfg(any(unix, windows))]
    let mut out = separate_plugin_stdout()?;
    #[cfg(not(any(unix, windows)))]
    let mut out = io::stdout();
    let mut announced = false;
    let result = (|| {
        let options = options.validated()?;
        if options.offline_rendering {
            return Err(error("CLAP offline rendering unsupported"));
        }
        let transport = Arc::new(SandboxTransport::open(path)?);
        let mut instance = ChildClapInstance::open(Path::new(bundle), id).map_err(error)?;
        let frames = options.max_block_frames;
        let stopped = instance
            .activate(options.sample_rate, frames as u32, V2_EVENT_CAPACITY)
            .map_err(error)?;
        // latency.changed during activate describes the initial latency, not a restart.
        let initial = instance.take_requests();
        let ready = manifest(stopped.layout(), id, frames);
        if let Err(e) = ready.validate(id, frames, &transport) {
            instance.deactivate(stopped).map_err(error)?;
            return Err(e);
        }
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        let audio = transport.clone();
        let worker = std::thread::spawn(move || run_clap_processor_worker(audio, stopped, tx));
        let startup = (|| {
            rx.recv().map_err(|_| error("CLAP worker lost"))??;
            let json = serde_json::to_string(&ready).map_err(|_| error("invalid CLAP manifest"))?;
            writeln!(out, "ready {json}")?;
            out.flush()?;
            announced = true;
            Ok::<_, SandboxError>(())
        })();
        if startup.is_err() {
            mark_crashed_unless_intentionally_closed(transport.health());
        }
        if initial.callback() {
            instance.callback();
        }
        let mut parent = ParentWatch::new();
        while !worker.is_finished() {
            // Vendors post work to this thread's queue even with no editor open.
            native_editor::NativeEditor::pump_main_run_loop();
            if parent.parent_is_gone() {
                // The worker may be stuck in vendor code. Do not wait for it.
                native_editor::NativeEditor::fast_exit(1);
            }
            let requests = instance.take_requests();
            if requests.callback() {
                instance.callback();
            }
            if requests.restart() {
                eprintln!("float-plugin-host: CLAP restart requested; restart is unsupported");
                mark_crashed_unless_intentionally_closed(transport.health());
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let (stopped, result) = worker
            .join()
            .map_err(|_| error("CLAP stopped processor lost"))?;
        instance.deactivate(stopped).map_err(error)?;
        startup?;
        result.map_err(error)
    })();
    if !announced && let Err(e) = &result {
        writeln!(out, "error {e}")?;
        out.flush()?;
    }
    result
}

type AudioResult = Result<(), &'static str>;
fn run_clap_processor_worker(
    transport: Arc<SandboxTransport>,
    stopped: Stopped,
    tx: std::sync::mpsc::SyncSender<Result<(), SandboxError>>,
) -> (Stopped, AudioResult) {
    let mut buffers = Buffers::new(stopped.layout());
    let mut processor = match stopped.start() {
        Ok(p) => p,
        Err(s) => {
            let _ = tx.send(Err(error("CLAP start failed")));
            return (*s, Err("CLAP start failed"));
        }
    };
    let _scheduling = AudioWorkerScheduling::enter_pro_audio(&transport);
    let _ = tx.send(Ok(()));
    let result = buffers.run(&transport, &mut processor);
    if result.is_err() {
        mark_crashed_unless_intentionally_closed(transport.health());
    }
    (processor.stop(), result)
}

type Stereo = [[f32; MAX_SANDBOX_BLOCK_FRAMES]; 2];
struct Buffers {
    layout: Layout,
    inputs: Vec<Stereo>,
    outputs: Vec<Stereo>,
    events: Box<InputEventCollector>,
    ordered: Vec<(u32, usize, Input)>,
    span_events: Vec<Input>,
    /// Stepped parameters as (ID, minimum, maximum), sorted by ID.
    stepped: Vec<(u32, f64, f64)>,
}
impl Buffers {
    fn new(layout: &Layout) -> Self {
        Self {
            layout: layout.clone(),
            inputs: vec![[[0.; MAX_SANDBOX_BLOCK_FRAMES]; 2]; layout.inputs.len()],
            outputs: vec![[[0.; MAX_SANDBOX_BLOCK_FRAMES]; 2]; layout.outputs.len()],
            events: Box::new(InputEventCollector::new()),
            ordered: Vec::with_capacity(V2_EVENT_CAPACITY),
            span_events: Vec::with_capacity(V2_EVENT_CAPACITY),
            stepped: {
                let mut stepped: Vec<_> = layout
                    .params
                    .iter()
                    .filter(|p| p.stepped)
                    .map(|p| (p.id, p.min, p.max))
                    .collect();
                stepped.sort_unstable_by_key(|p| p.0);
                stepped
            },
        }
    }
    fn run(
        &mut self,
        transport: &SandboxTransport,
        processor: &mut ChildClapProcessor,
    ) -> AudioResult {
        let mut last_sequence = 0;
        let mut last_heartbeat = Instant::now();
        let mut idle = ChildWait::new();
        let mut parent = ParentWatch::new();
        while child_process_health_allows_work(transport.health().load(Ordering::Acquire)) {
            if parent.parent_is_gone() {
                return Err("parent gone");
            }
            if last_heartbeat.elapsed() >= SANDBOX_HEARTBEAT_PERIOD {
                transport
                    .heartbeat_sequence()
                    .fetch_add(1, Ordering::AcqRel);
                last_heartbeat = Instant::now();
            }
            let flags = transport.restart_component_flags().load(Ordering::Acquire);
            if flags & RESTART_PAUSE_REQUEST != 0 {
                transport
                    .restart_component_flags()
                    .fetch_or(RESTART_PAUSED, Ordering::AcqRel);
                while child_process_health_allows_work(transport.health().load(Ordering::Acquire))
                    && transport.restart_component_flags().load(Ordering::Acquire)
                        & RESTART_PAUSE_REQUEST
                        != 0
                {
                    if parent.parent_is_gone() {
                        transport.health().store(HEALTH_CRASHED, Ordering::Release);
                        break;
                    }
                    std::thread::yield_now();
                }
                transport
                    .restart_component_flags()
                    .fetch_and(!RESTART_PAUSED, Ordering::AcqRel);
                continue;
            }
            let sequence = transport.next_pending_input_sequence(last_sequence);
            if sequence == last_sequence {
                idle.idle(transport, last_sequence);
                continue;
            }
            if sequence <= transport.retired_input_sequence().load(Ordering::Acquire) {
                last_sequence = sequence;
                continue;
            }
            idle.woke();
            if !transport.begin_output_block(sequence) {
                idle.pause(transport);
                continue;
            }
            let block = sequence as usize % SANDBOX_RING_BLOCKS;
            let Some(info) = transport.try_read_transport_info(block) else {
                transport.abort_output_block(sequence);
                continue;
            };
            if transport.observe_timeline_epoch(info.timeline_epoch) {
                reset_audio_timeline_epoch(
                    transport,
                    &mut self.events,
                    sequence,
                    info.timeline_epoch,
                    || {
                        processor.reset();
                        Ok(())
                    },
                )
                .map_err(|_| "epoch barrier failed")?;
                last_sequence = sequence;
                continue;
            }
            if let Err(e) = self.render(transport, processor, last_sequence, sequence) {
                transport.abort_output_block(sequence);
                return Err(e);
            }
            transport.publish_output_block(sequence);
            last_sequence = sequence;
        }
        Ok(())
    }
    fn render(
        &mut self,
        t: &SandboxTransport,
        p: &mut ChildClapProcessor,
        last: u64,
        seq: u64,
    ) -> AudioResult {
        let block = seq as usize % SANDBOX_RING_BLOCKS;
        let frames = t.input_frame_count(block).load(Ordering::Acquire) as usize;
        let spans = t.input_subspans(seq, frames).ok_or("invalid subspans")?;
        let base = v2_header_offset(block);
        let count = protocol_v2::Header::decode(&t.mmap[base..base + V2_HEADER_BYTES])
            .map_err(|_| "invalid header")?
            .subspan_count as usize;
        let stats = self.events.collect(t, last, seq);
        t.record_input_event_stats(stats);
        if stats.dropped_events != 0 {
            return Err("input event loss");
        }
        for (i, port) in self.layout.inputs.iter().enumerate() {
            let [l, r] = &mut self.inputs[i];
            l[..frames].fill(0.);
            r[..frames].fill(0.);
            t.read_bus_input(seq, i, port.channels as u32, frames, l, r);
        }
        for span in &spans[..count] {
            let start = span.frame_offset as usize;
            let end = start + span.frames as usize;
            self.prepare_events(*span)?;
            let mut channels: [&[f32]; MAX_AUDIO_BUSES * 2] = [&[]; MAX_AUDIO_BUSES * 2];
            let mut n = 0;
            for (port, data) in self.layout.inputs.iter().zip(&self.inputs) {
                for channel in &data[..port.channels] {
                    channels[n] = &channel[start..end];
                    n += 1;
                }
            }
            p.process(end - start, &channels[..n], &self.span_events)?;
            for (i, port) in self.layout.outputs.iter().enumerate() {
                for c in 0..port.channels {
                    self.outputs[i][c][start..end].copy_from_slice(&p.output(i, c)[..end - start]);
                }
            }
        }
        for (i, port) in self.layout.outputs.iter().enumerate() {
            let [l, r] = &self.outputs[i];
            let right = &r[..if port.channels == 2 { frames } else { 0 }];
            t.write_bus_output(seq, i, port.channels as u32, frames, &l[..frames], right);
            if port.main {
                t.write_legacy_output_from_bus(seq, frames, &l[..frames], right);
            }
        }
        Ok(())
    }
    fn prepare_events(&mut self, span: protocol_v2::SubspanRecord) -> AudioResult {
        self.ordered.clear();
        self.span_events.clear();
        // v2 writes parameter records first, then MIDI. Break ties by wire order.
        for e in self.events.parameter_events() {
            if let Some(offset) = rebased_subspan_event_offset(e.sample_offset as usize, span) {
                let time = offset as u32;
                // The parent admits any value in range, such as an interpolated
                // lane. A stepped parameter takes the nearest step.
                let value = match self.stepped.binary_search_by_key(&e.parameter_id, |p| p.0) {
                    Ok(i) => e.value.round().clamp(self.stepped[i].1, self.stepped[i].2),
                    Err(_) => e.value,
                };
                self.ordered.push((
                    time,
                    self.ordered.len(),
                    Input::Param(time, e.parameter_id, value),
                ));
            }
        }
        for e in self.events.midi_events() {
            let Some(offset) = rebased_subspan_event_offset(e.sample_offset as usize, span) else {
                continue;
            };
            if self.ordered.len() == V2_EVENT_CAPACITY {
                return Err("CLAP event overflow");
            }
            let time = offset as u32;
            let [status, key, velocity] = e.data;
            let Some(port) = self.layout.note_inputs.first() else {
                continue;
            };
            let input = if matches!(status & 0xf0, 0x80 | 0x90) && port.accepts_clap() {
                Input::Note(
                    time,
                    0,
                    (status & 15).into(),
                    key.into(),
                    (status & 0xf0 == 0x90 && velocity != 0).then_some(f64::from(velocity) / 127.),
                )
            } else if port.accepts_midi() {
                Input::Midi(time, 0, e.data)
            } else {
                continue;
            };
            self.ordered.push((time, self.ordered.len(), input));
        }
        self.ordered.sort_unstable_by_key(|e| (e.0, e.1));
        self.span_events.extend(self.ordered.iter().map(|e| e.2));
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::clap_fixture::{COUNTS, fixture};
    #[test]
    fn bounded_worker_subspans() {
        let mut instance = ChildClapInstance::open(fixture(), "test.gain").unwrap();
        let stopped = instance.activate(48000., 64, V2_EVENT_CAPACITY).unwrap();
        let t = SandboxTransport::create(0).unwrap();
        let ready = manifest(stopped.layout(), "test.gain", 64);
        ready.validate("test.gain", 64, &t).unwrap();
        t.initialize_bus_descriptors(&ready.ready.bus_inputs, &ready.ready.bus_outputs);
        let mut buffers = Buffers::new(stopped.layout());
        let mut processor = stopped.start().ok().unwrap();
        let span = protocol_v2::SubspanRecord {
            frame_offset: 0,
            frames: 24,
            content_start: 0,
            loop_iteration: 0,
            beat_f64_bits: 0,
            tempo_f64_bits: 120f64.to_bits(),
            signature_numerator: 4,
            signature_denominator: 4,
            transport_flags: TRANSPORT_FLAG_VALID,
            context_validity: 1,
        };
        let spans = [
            span,
            protocol_v2::SubspanRecord {
                frame_offset: 24,
                frames: 40,
                ..span
            },
        ];
        assert!(t.reserve_input_slot(1));
        t.input_frame_count(1).store(64, Ordering::Release);
        t.input_generation(1).store(1, Ordering::SeqCst);
        t.input_stream_epoch(1).store(1, Ordering::Release);
        t.atomic_u64(INPUT_DELIVERY_RENDER_BASE + 8)
            .store(64, Ordering::Release);
        t.write_bus_input(1, 0, 2, 64, Some(&[1.; 64]), Some(&[1.; 64]));
        for (i, (offset, value)) in [(24, -20f64), (23, 0.), (25, 0.)].into_iter().enumerate() {
            t.param_event_id(1, i).store(7, Ordering::Relaxed);
            t.param_event_offset(1, i).store(offset, Ordering::Relaxed);
            t.param_event_value(1, i)
                .store(value.to_bits(), Ordering::Relaxed);
        }
        t.param_event_count(1).store(3, Ordering::Release);
        t.write_v2_input(1, 64, Some(&spans));
        assert!(t.input_owner_cas(
            1,
            protocol_v2::SlotOwner::Writing,
            protocol_v2::SlotOwner::Ready
        ));
        COUNTS.with(|c| c.set(Some((0, 0))));
        assert!(t.begin_output_block(1));
        buffers.render(&t, &mut processor, 0, 1).unwrap();
        t.publish_output_block(1);
        assert_eq!(COUNTS.with(|c| c.take()), Some((0, 0)));
        assert!(t.begin_output_read(1));
        for i in 0..64 {
            let expected = if i == 24 { 0.1 } else { 1. };
            assert!(
                (t.bus_output_frame(1, 0, i).0 - expected).abs() < 1e-6,
                "{i}"
            );
        }
        t.end_output_read(1);
        instance.deactivate(processor.stop()).unwrap();
    }
    #[test]
    fn ready_rejects_legacy_mismatch_latency_and_bad_domains() {
        let mut instance = ChildClapInstance::open(fixture(), "test.gain").unwrap();
        let stopped = instance.activate(48000., 64, V2_EVENT_CAPACITY).unwrap();
        let t = SandboxTransport::create(0).unwrap();
        let mut msg = manifest(stopped.layout(), "test.gain", 64);
        let line = format!("ready {}", serde_json::to_string(&msg).unwrap());
        assert!(parse(&line, "test.gain", 64, &t).is_ok());
        assert!(parse(&line, "wrong", 64, &t).is_err());
        assert!(parse("ready", "test.gain", 64, &t).is_err());
        assert!(parse(&line, "test.gain", 32, &t).is_err());
        msg.ready.latency = 4097;
        assert!(msg.validate("test.gain", 64, &t).is_err());
        msg.ready.latency = 0;
        // Duplicate IDs are refused even when one of them is read-only.
        msg.ready.parameters[1].id = 7;
        assert!(msg.validate("test.gain", 64, &t).is_err());
        msg.ready.parameters[1].id = 8;
        msg.ready.parameters[0].max_plain = f64::INFINITY;
        assert!(msg.validate("test.gain", 64, &t).is_err());
        instance.deactivate(stopped).unwrap();
    }
}
