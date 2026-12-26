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
        let transport = Arc::new(SandboxTransport::open(path)?);
        let mut instance = ChildClapInstance::open(Path::new(bundle), id).map_err(error)?;
        let frames = options.max_block_frames;
        let offline = options
            .offline_rendering
            .then(|| instance.enable_offline())
            .transpose()
            .map_err(error)?;
        let (tx, commands) = std::sync::mpsc::sync_channel(64);
        std::thread::spawn(move || {
            let stdin = io::stdin();
            let mut reader = BufReader::new(stdin.lock());
            while let Ok(Some(line)) = read_bounded_line(&mut reader) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let mut parent = ParentWatch::new();
        let mut previous: Option<ReadyMessage> = None;
        let mut last = 0;
        let mut restarting_activation = false;
        let mut pending_load = false;
        loop {
            let stopped = instance
                .activate(options.sample_rate, frames as u32, V2_EVENT_CAPACITY)
                .map_err(error)?;
            // Do not acknowledge READY or a pending load with an already obsolete
            // manifest. The processor is still stopped, so no worker handshake yet.
            if restart_requested(&mut instance) {
                instance.deactivate(stopped).map_err(error)?;
                if restarting_activation {
                    return Err(error("CLAP repeatedly requested restart during activation"));
                }
                restarting_activation = true;
                continue;
            }
            restarting_activation = false;
            let mut ready = manifest(stopped.layout(), id, frames);
            ready.ready.offline_rendering_enabled = offline;
            let contract = &ready.ready;
            if let Some(old) = &previous
                && (old.bus_inputs != contract.bus_inputs
                    || old.bus_outputs != contract.bus_outputs
                    || old.accepts_midi != contract.accepts_midi)
            {
                instance.deactivate(stopped).map_err(error)?;
                return Err(error("CLAP ports changed across restart"));
            }
            if let Err(e) = ready.validate(id, frames, &transport) {
                instance.deactivate(stopped).map_err(error)?;
                return Err(e);
            }
            admit_vst3_ready_latency(&transport, contract.latency);
            if pending_load && let Err(e) = refresh(&mut instance, &transport) {
                instance.deactivate(stopped).map_err(error)?;
                return Err(e);
            }
            let (started, rx) = std::sync::mpsc::sync_channel(1);
            let audio = transport.clone();
            let gate = Arc::new(WorkerGate::default());
            let audio_gate = gate.clone();
            let worker = std::thread::spawn(move || {
                run_clap_processor_worker(audio, stopped, started, audio_gate, last)
            });
            let result = (|| {
                while !worker.is_finished() {
                    pump(&mut parent);
                    match rx.try_recv() {
                        Ok(result) => {
                            result?;
                            break;
                        }
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            return Err(error("CLAP worker lost"));
                        }
                        _ => std::thread::sleep(Duration::from_millis(1)),
                    }
                }
                if worker.is_finished() {
                    return Err(error("CLAP start failed"));
                }
                if !announced {
                    let json = serde_json::to_string(&ready)
                        .map_err(|_| error("invalid CLAP manifest"))?;
                    writeln!(out, "ready {json}")?;
                    out.flush()?;
                    announced = true;
                } else if std::mem::take(&mut pending_load) {
                    writeln!(out, "ok")?;
                    out.flush()?;
                }

                while !worker.is_finished() {
                    pump(&mut parent);
                    if restart_requested(&mut instance) {
                        return Ok(true);
                    }
                    if let Ok(line) = commands.try_recv() {
                        let (cmd, arg) = line.trim().split_once(' ').unwrap_or((line.trim(), ""));
                        let reply = match cmd {
                            "silence_and_authorize_rebase" => {
                                signal(&gate, REARM, RUN, &mut parent, &worker)?;
                                Ok("ok".into())
                            }
                            "reset" => {
                                signal(&gate, RESET, RUN, &mut parent, &worker)?;
                                Ok("ok".into())
                            }
                            "flush" => {
                                let pair = arg
                                    .split_once(' ')
                                    .and_then(|(i, v)| Some((i.parse().ok()?, v.parse().ok()?)));
                                if let Some((id, value)) =
                                    pair.filter(|&(i, v)| transport.parameter_value_is_valid(i, v))
                                {
                                    gate.id.store(id, Ordering::Relaxed);
                                    gate.value.store(value.to_bits(), Ordering::Relaxed);
                                    signal(&gate, FLUSH, RUN, &mut parent, &worker)?;
                                    let expected =
                                        f64::from_bits(gate.value.load(Ordering::Relaxed));
                                    if !expected.is_finite() {
                                        Err("invalid parameter")
                                    } else if instance.value(id).is_some_and(|v| {
                                        v == expected || v == f64::from(expected as f32)
                                    }) {
                                        Ok("ok".into())
                                    } else {
                                        Ok("ok pending".into())
                                    }
                                } else {
                                    Err("invalid parameter")
                                }
                            }
                            // A value is readable on main at any time. Parking the
                            // worker for it would drop audio on every read.
                            "initial_values" => {
                                initial_values(&mut instance, contract, &transport, arg)
                            }
                            "params" => Ok(crate::params_reply(arg, |id| {
                                if contract.parameters.iter().any(|p| p.id == id) {
                                    instance.value(id).map(Some).ok_or(())
                                } else {
                                    Ok(None)
                                }
                            })),
                            "param" => control(&mut instance, contract, cmd, arg),
                            "save" | "load" => {
                                signal(&gate, PAUSE, PARKED, &mut parent, &worker)?;
                                let reply = control(&mut instance, contract, cmd, arg);
                                if cmd == "load" && reply.is_ok() {
                                    if restart_requested(&mut instance) {
                                        pending_load = true;
                                        return Ok(true);
                                    }
                                    refresh(&mut instance, &transport)?;
                                }
                                gate.store(RUN, Ordering::Release);
                                reply
                            }
                            "quit" => {
                                writeln!(out, "ok")?;
                                out.flush()?;
                                return Ok(false);
                            }
                            _ => Err("unsupported command"),
                        };
                        writeln!(
                            out,
                            "{}",
                            reply.unwrap_or_else(|reason| format!("error {reason}"))
                        )?;
                        out.flush()?;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Ok::<bool, SandboxError>(false)
            })();
            // Join even after a failed control write: only main may deactivate.
            gate.store(STOP, Ordering::Release);
            while !worker.is_finished() {
                pump(&mut parent);
                std::thread::sleep(Duration::from_millis(1));
            }
            let (stopped, audio_result, sequence) = worker
                .join()
                .map_err(|_| error("CLAP stopped processor lost"))?;
            if matches!(result, Ok(true)) {
                transport
                    .restart_component_flags()
                    .fetch_or(RESTART_PAUSED, Ordering::AcqRel);
            }
            instance.deactivate(stopped).map_err(error)?;
            audio_result.map_err(error)?;
            if !result? {
                return Ok(());
            }
            // This restart serves every request made so far. One made while
            // stopping must not count as a second request during activation.
            restart_requested(&mut instance);
            previous = Some(ready.ready);
            last = sequence;
        }
    })();
    if !announced && let Err(e) = &result {
        writeln!(out, "error {e}")?;
        out.flush()?;
    }
    result
}
/// Runs pending main-thread callbacks and reports whether a restart was requested.
fn restart_requested(instance: &mut ChildClapInstance) -> bool {
    let mut restart = false;
    // A callback may request a restart or another callback. Bounded, so a
    // plugin that asks again every time cannot hold main.
    for _ in 0..8 {
        let requests = instance.take_requests();
        restart |= requests.restart();
        if !requests.callback() {
            break;
        }
        instance.callback();
    }
    restart
}
// At most 576 * (10 decimal digits + colon + 16 hex digits + space) plus
// the header fits in MAX_CONTROL_LINE_BYTES. No vendor strings cross here.
fn initial_values(
    instance: &mut ChildClapInstance,
    contract: &ReadyMessage,
    t: &SandboxTransport,
    arg: &str,
) -> Result<String, &'static str> {
    use std::fmt::Write;
    let start = arg.parse::<usize>().map_err(|_| "bad page")?;
    let generation = t.atomic_u32(PARAMETER_DOMAIN_KIND).load(Ordering::SeqCst);
    let writable = contract.parameters.iter().filter(|p| !p.read_only);
    let mut line = format!("values {generation} {}", writable.clone().count());
    for p in writable.skip(start).take(CLAP_VALUE_PAGE) {
        let v = instance.value(p.id).ok_or("value unavailable")?;
        write!(line, " {}:{:x}", p.id, v.to_bits()).map_err(|_| "bad value")?;
    }
    Ok(line)
}
// Called exclusively on main. `save` and `load` run after the worker
// acknowledged the block boundary.
fn control(
    instance: &mut ChildClapInstance,
    contract: &ReadyMessage,
    cmd: &str,
    arg: &str,
) -> Result<String, &'static str> {
    match cmd {
        "param" => arg
            .parse()
            .ok()
            .filter(|id| contract.parameters.iter().any(|p| p.id == *id))
            .and_then(|id| instance.value(id))
            .map(|v| format!("ok {v}"))
            .ok_or("unknown parameter"),
        "save" => match instance.save_optional()? {
            None => Ok("no_clap_state".into()),
            Some(bytes) => std::fs::write(arg, bytes)
                .map(|_| "ok".into())
                .map_err(|_| "state write failed"),
        },
        "load" => std::fs::read(arg)
            .map_err(|_| "state read failed")
            .and_then(|data| instance.load(&data))
            .map(|_| "ok".into()),
        _ => Err("unsupported command"),
    }
}
/// Republishes the latency after a load. The successful reply is the parent's
/// cue to read values again, as for VST3 and AU. A host load is not a vendor
/// edit, so no editor event is published.
fn refresh(instance: &mut ChildClapInstance, t: &SandboxTransport) -> Result<(), SandboxError> {
    let latency = instance.latency();
    if latency > MAX_SANDBOX_LATENCY_SAMPLES as u32 {
        return Err(error("invalid CLAP latency after load"));
    }
    admit_vst3_ready_latency(t, latency);
    Ok(())
}
fn pump(parent: &mut ParentWatch) {
    native_editor::NativeEditor::pump_main_run_loop();
    if parent.parent_is_gone() {
        native_editor::NativeEditor::fast_exit(1);
    }
}
const RUN: u32 = 0;
const PAUSE: u32 = 1;
const PARKED: u32 = 2;
const RESET: u32 = 3;
const STOP: u32 = 4;
const REARM: u32 = 5;
const FLUSH: u32 = 6;
// Single writer; command and acknowledgement release/acquire publish the payload.
#[derive(Default)]
struct WorkerGate {
    command: AtomicU32,
    id: AtomicU32,
    value: AtomicU64,
}
impl std::ops::Deref for WorkerGate {
    type Target = AtomicU32;
    fn deref(&self) -> &AtomicU32 {
        &self.command
    }
}
fn signal<T>(
    gate: &AtomicU32,
    request: u32,
    ack: u32,
    parent: &mut ParentWatch,
    worker: &std::thread::JoinHandle<T>,
) -> Result<(), SandboxError> {
    gate.store(request, Ordering::Release);
    let until = Instant::now() + SANDBOX_HANG_DEADLINE;
    while gate.load(Ordering::Acquire) != ack {
        pump(parent);
        if worker.is_finished() || Instant::now() >= until {
            return Err(error("CLAP worker did not acknowledge control"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

type AudioResult = Result<(), &'static str>;
fn run_clap_processor_worker(
    transport: Arc<SandboxTransport>,
    stopped: Stopped,
    tx: std::sync::mpsc::SyncSender<Result<(), SandboxError>>,
    gate: Arc<WorkerGate>,
    mut last: u64,
) -> (Stopped, AudioResult, u64) {
    let mut buffers = Buffers::new(stopped.layout());
    let mut processor = match stopped.start() {
        Ok(p) => p,
        Err(s) => {
            let _ = tx.send(Err(error("CLAP start failed")));
            return (*s, Err("CLAP start failed"), last);
        }
    };
    let _scheduling = AudioWorkerScheduling::enter_pro_audio(&transport);
    transport
        .heartbeat_sequence()
        .fetch_add(1, Ordering::AcqRel);
    transport
        .restart_component_flags()
        .fetch_and(!RESTART_PAUSED, Ordering::AcqRel);
    let _ = tx.send(Ok(()));
    let result = buffers.run(&transport, &mut processor, &gate, &mut last);
    if result.is_err() {
        mark_crashed_unless_intentionally_closed(transport.health());
    }
    (processor.stop(), result, last)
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
        gate: &WorkerGate,
        sequence_cursor: &mut u64,
    ) -> AudioResult {
        let mut last_sequence = *sequence_cursor;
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
            match gate.load(Ordering::Acquire) {
                STOP => {
                    *sequence_cursor = last_sequence;
                    break;
                }
                REARM => {
                    authorize_capture_rebase_after_silence(transport, || {
                        self.silence(processor).map_err(str::to_owned)
                    })
                    .map_err(|_| "CLAP re-arm failed")?;
                    let _ = gate.compare_exchange(REARM, RUN, Ordering::AcqRel, Ordering::Acquire);
                    continue;
                }
                FLUSH => {
                    let id = gate.id.load(Ordering::Relaxed);
                    let value =
                        self.plain_value(id, f64::from_bits(gate.value.load(Ordering::Relaxed)));
                    // Reply through the same gate before releasing RUN. NaN cannot
                    // be a valid parameter and reports rejection without losing the worker.
                    let applied = if processor.flush_parameter(id, value).is_ok() {
                        value
                    } else {
                        f64::NAN
                    };
                    gate.value.store(applied.to_bits(), Ordering::Relaxed);
                    let _ = gate.compare_exchange(FLUSH, RUN, Ordering::AcqRel, Ordering::Acquire);
                    continue;
                }
                RESET => {
                    processor.reset();
                    let _ = gate.compare_exchange(RESET, RUN, Ordering::AcqRel, Ordering::Acquire);
                    continue;
                }
                PAUSE => {
                    transport
                        .restart_component_flags()
                        .fetch_or(RESTART_PAUSED, Ordering::AcqRel);
                    let _ =
                        gate.compare_exchange(PAUSE, PARKED, Ordering::AcqRel, Ordering::Acquire);
                    while gate.load(Ordering::Acquire) == PARKED {
                        if parent.parent_is_gone() {
                            // Main may be stuck in vendor code, such as a
                            // modal dialog opened by a rejected state.
                            native_editor::NativeEditor::fast_exit(1);
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    transport
                        .heartbeat_sequence()
                        .fetch_add(1, Ordering::AcqRel);
                    transport
                        .restart_component_flags()
                        .fetch_and(!RESTART_PAUSED, Ordering::AcqRel);
                    continue;
                }
                _ => {}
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
            let epoch_changed = transport.observe_timeline_epoch(info.timeline_epoch);
            if epoch_changed
                && !self.layout.note_inputs.is_empty()
                && !self.layout.inputs.iter().any(|port| port.main)
            {
                // The instrument owns the first block of the new epoch. Reset in
                // FIFO order without retiring its chase or subsequent note-offs.
                processor.reset();
                self.events.instrument_reset = true;
                transport.complete_epoch_reset(info.timeline_epoch);
                last_sequence = sequence - 1; // Never catch up across the discontinuity.
            } else if epoch_changed {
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
    // Stopped-transport barrier: send releases on the same port and dialect as
    // render. A vendor reset here would also discard state still being loaded.
    fn silence(&mut self, processor: &mut ChildClapProcessor) -> AudioResult {
        let Some(port) = self.layout.note_inputs.first() else {
            return Ok(());
        };
        let channels = [&[0.0][..]; MAX_AUDIO_BUSES * 2];
        let n: usize = self.layout.inputs.iter().map(|p| p.channels).sum();
        self.span_events.clear();
        for channel in 0..16 {
            if port.accepts_clap() {
                // The adapter accepts concrete keys, not wildcard note-offs.
                for key in 0..128 {
                    self.span_events.push(Input::Note(0, 0, channel, key, None));
                }
            }
            if port.accepts_midi() {
                for cc in [123, 120] {
                    self.span_events
                        .push(Input::Midi(0, 0, [0xb0 | channel as u8, cc, 0]));
                }
            }
            if self.span_events.len() + 130 > V2_EVENT_CAPACITY || channel == 15 {
                processor.process(1, &channels[..n], &self.span_events)?;
                self.span_events.clear();
            }
        }
        Ok(())
    }

    // Both interpolated lanes and manual edits may be fractional.
    fn plain_value(&self, id: u32, value: f64) -> f64 {
        match self.stepped.binary_search_by_key(&id, |p| p.0) {
            Ok(i) => value.round().clamp(self.stepped[i].1, self.stepped[i].2),
            Err(_) => value,
        }
    }

    fn prepare_events(&mut self, span: protocol_v2::SubspanRecord) -> AudioResult {
        self.ordered.clear();
        self.span_events.clear();
        // v2 writes parameter records first, then MIDI. Break ties by wire order.
        for e in self.events.parameter_events() {
            if let Some(offset) = rebased_subspan_event_offset(e.sample_offset as usize, span) {
                let time = offset as u32;
                let value = self.plain_value(e.parameter_id, e.value);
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
        t.note_event_offset(1, 0).store(27, Ordering::Relaxed);
        t.note_event_key(1, 0).store(60, Ordering::Relaxed);
        t.note_event_flags(1, 0)
            .store((0xb0 << 8) | 100, Ordering::Relaxed);
        t.note_event_count(1).store(1, Ordering::Release);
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
        assert!(
            buffers
                .span_events
                .iter()
                .any(|event| matches!(event, Input::Midi(3, 0, [0xb0, 60, 100])))
        );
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
        assert!(parse(&line, "test.gain", 64, false).is_ok());
        assert!(parse(&line, "wrong", 64, false).is_err());
        assert!(parse("ready", "test.gain", 64, false).is_err());
        assert!(parse(&line, "test.gain", 32, false).is_err());
        assert!(parse(&line, "test.gain", 64, true).is_err());
        msg.ready.offline_rendering_enabled = Some(true);
        let unexpected = format!("ready {}", serde_json::to_string(&msg).unwrap());
        assert!(parse(&unexpected, "test.gain", 64, false).is_err());
        assert!(parse(&unexpected, "test.gain", 64, true).is_ok());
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
    #[test]
    fn parent_ready_check_keeps_the_table_the_child_published() {
        let mut instance = ChildClapInstance::open(fixture(), "test.gain").unwrap();
        let stopped = instance.activate(48000., 64, V2_EVENT_CAPACITY).unwrap();
        let t = SandboxTransport::create(0).unwrap();
        let startup = manifest(stopped.layout(), "test.gain", 64);
        let line = format!("ready {}", serde_json::to_string(&startup).unwrap());
        // A plug-in may restart right after its first start. The child then
        // publishes the new ranges before the parent reads the startup READY.
        let mut restarted = manifest(stopped.layout(), "test.gain", 64);
        let parameter = restarted
            .ready
            .parameters
            .iter_mut()
            .find(|p| !p.read_only)
            .unwrap();
        let (id, old_min, old_max) = (parameter.id, parameter.min_plain, parameter.max_plain);
        parameter.min_plain = old_max + 10.0;
        parameter.max_plain = old_max + 11.0;
        parameter.default_plain = old_max + 10.0;
        parameter.default_value = old_max + 10.0;
        restarted.validate("test.gain", 64, &t).unwrap();
        assert!(parse(&line, "test.gain", 64, false).is_ok());
        assert!(t.parameter_value_is_valid(id, old_max + 10.5));
        assert!(!t.parameter_value_is_valid(id, old_min));
        instance.deactivate(stopped).unwrap();
    }
}
