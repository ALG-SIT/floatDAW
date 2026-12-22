use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use float_engine::{
    AudioBackendAdapter, AudioOutputStream, BackendEvent, CpalBackend, CpalOutputStream,
    EngineServiceThread, MasterOutputMapping, RtCallback, RtProcessor, StreamRequest,
};
use float_tools::{HttpAuthRegistry, StreamableHttpHandle, ToolApiBackend, serve_streamable_http};
use rubato::{FftFixedOut, Resampler};

use crate::facade::{BackendStatusView, SrModeView};

const STEREO: usize = 2;
// CoreAudio normally honours the requested block size, while WASAPI shared mode
// can deliver the device period instead (for example 960 frames at 96 kHz).
// Keep format-conversion storage large enough for either behaviour without
// allocating in the realtime callback.
const MIN_CALLBACK_CAPACITY_FRAMES: usize = 8_192;
// CompiledGraph preallocates its per-track scratch for blocks up to this size.
const MAX_PROCESS_BLOCK_FRAMES: usize = 4_096;

impl crate::DesktopRuntime {
    /// Applies live output and metronome settings outside the audio callback.
    pub(crate) fn apply_audio_settings(
        &self,
        audio: &crate::settings::AudioSettings,
        input_period_changed: bool,
    ) -> Result<(), String> {
        // Keep the host handle locked through the reconfigure round trip.
        if let Some(host) = self
            .audio
            .lock()
            .map_err(|_| "audio host lock poisoned")?
            .as_ref()
        {
            // Match startup: an unset rate request preserves the project rate.
            let snapshot = self
                .service()
                .snapshot()
                .map_err(|error| error.to_string())?;
            // An unapplied metronome change is not a period-only edit either.
            let skip_if_unchanged = input_period_changed
                && audio.metronome_volume == self.service().transport().metronome_volume();
            host.reconfigure(
                OutputRequest {
                    device_id: audio.output_device.clone(),
                    master_output: audio.master_output,
                    sample_rate: audio
                        .sample_rate_for_project(snapshot.project().meta().sample_rate()),
                    buffer_size: audio.buffer_size.unwrap_or(256),
                },
                skip_if_unchanged,
            )?;
        }
        let enabled = self.service().transport().is_metronome_enabled();
        self.facade
            .set_metronome(enabled, audio.metronome_volume)
            .map_err(|error| error.to_string())
    }
}

/// Desktop-owned Tokio runtime and resident Streamable HTTP server handle.
pub struct ResidentHttpServer {
    runtime: tokio::runtime::Runtime,
    handle: Option<StreamableHttpHandle>,
}

impl ResidentHttpServer {
    /// Starts the loopback server with the same registry used by trusted UI commands.
    pub fn start(
        api: Arc<dyn ToolApiBackend>,
        auth: HttpAuthRegistry,
    ) -> Result<Self, std::io::Error> {
        let runtime = tokio::runtime::Runtime::new()?;
        let handle = runtime.block_on(serve_streamable_http(
            api,
            auth,
            vec![
                "http://127.0.0.1".to_owned(),
                "http://localhost".to_owned(),
                "tauri://localhost".to_owned(),
            ],
        ))?;
        Ok(Self {
            runtime,
            handle: Some(handle),
        })
    }

    /// Returns the bound loopback address while the server is resident.
    pub fn address(&self) -> Option<std::net::SocketAddr> {
        self.handle.as_ref().map(|handle| handle.address)
    }
}

impl Drop for ResidentHttpServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = self.runtime.block_on(handle.shutdown());
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct OutputRequest {
    device_id: Option<String>,
    master_output: MasterOutputMapping,
    sample_rate: u32,
    buffer_size: u32,
}

impl OutputRequest {
    fn can_skip_reconfigure(&self, requested: &Self, skip_if_unchanged: bool) -> bool {
        skip_if_unchanged && self == requested
    }
}

/// Messages sent to the background AudioHost thread to control its lifecycle or reconfigure.
enum AudioHostMessage {
    Stop,
    Reconfigure {
        output: OutputRequest,
        response: mpsc::SyncSender<Result<(), String>>,
        skip_if_unchanged: bool,
    },
}

/// How the audio host drives the RT processor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum AudioMode {
    /// Open the configured (or default) CPAL output device.
    #[default]
    Device,
    /// No device: pace a `NullBackend` in real time so transport, meters, and the output
    /// tap behave exactly as with a device. Used by `--headless --no-audio` and CI.
    Null,
}

pub struct AudioHost {
    sender: mpsc::Sender<AudioHostMessage>,
    thread: Option<JoinHandle<()>>,
}

struct AudioHostControl {
    status: Arc<Mutex<BackendStatusView>>,
    service: Arc<EngineServiceThread>,
}

/// Moves the sole RT processor into one device callback and returns it when the
/// stopped stream drops its callback on the non-RT audio-host thread.
struct ProcessorLease {
    processor: Option<RtProcessor>,
    return_sender: mpsc::SyncSender<RtProcessor>,
}

impl ProcessorLease {
    fn process(&mut self, output: &mut [f32]) {
        self.processor
            .as_mut()
            .expect("processor lease is live")
            .process(output);
    }
}

impl Drop for ProcessorLease {
    fn drop(&mut self) {
        if let Some(processor) = self.processor.take() {
            let _ = self.return_sender.send(processor);
        }
    }
}

impl AudioHost {
    pub fn start(
        rt: RtProcessor,
        mode: AudioMode,
        output_target: (Option<String>, MasterOutputMapping),
        sample_rate: u32,
        buffer_size: u32,
        status: Arc<Mutex<BackendStatusView>>,
        service: Arc<EngineServiceThread>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("float-audio-host".to_owned())
            .spawn(move || match mode {
                AudioMode::Device => run_audio_host(
                    rt,
                    output_target,
                    sample_rate,
                    buffer_size,
                    receiver,
                    status,
                    service,
                ),
                AudioMode::Null => {
                    run_null_audio_host(rt, sample_rate, buffer_size, receiver, status, service)
                }
            })
            .ok();
        Self { sender, thread }
    }

    fn reconfigure(&self, output: OutputRequest, skip_if_unchanged: bool) -> Result<(), String> {
        let (response, rx) = mpsc::sync_channel(1);
        self.sender
            .send(AudioHostMessage::Reconfigure {
                output,
                response,
                skip_if_unchanged,
            })
            .map_err(|e| e.to_string())?;

        rx.recv().map_err(|e| e.to_string())?
    }
}

impl Drop for AudioHost {
    fn drop(&mut self) {
        let _ = self.sender.send(AudioHostMessage::Stop);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve_after_output_startup_failure(
    receiver: mpsc::Receiver<AudioHostMessage>,
    initial: &OutputRequest,
    startup_error: &str,
) {
    // No stream was opened. A period-only save with the same output request
    // needs no I/O; all other applies still fail with the original diagnostic.
    while let Ok(AudioHostMessage::Reconfigure {
        output,
        response,
        skip_if_unchanged,
    }) = receiver.recv()
    {
        let result = if initial.can_skip_reconfigure(&output, skip_if_unchanged) {
            Ok(())
        } else {
            Err(startup_error.to_owned())
        };
        let _ = response.send(result);
    }
}

fn run_audio_host(
    rt: RtProcessor,
    initial_output_target: (Option<String>, MasterOutputMapping),
    initial_sample_rate: u32,
    initial_buffer_size: u32,
    receiver: mpsc::Receiver<AudioHostMessage>,
    status: Arc<Mutex<BackendStatusView>>,
    service: Arc<EngineServiceThread>,
) {
    let mut backend = CpalBackend::new();
    let control = AudioHostControl { status, service };

    let mut rt_slot = Some(rt);

    let (device_id, master_output) = initial_output_target;
    let mut previous_request = OutputRequest {
        device_id,
        master_output,
        sample_rate: initial_sample_rate,
        buffer_size: initial_buffer_size,
    };

    // The graph was compiled at the project's own rate, which an explicit
    // settings rate may differ from. Start from the real graph rate so that
    // `open_stream` resamples the project when they differ; assuming the
    // requested rate here fed a 48 kHz graph to a 96 kHz stream unresampled,
    // playing every project at double speed.
    let mut project_sr = graph_sample_rate(&control.service, initial_sample_rate);

    let open_res = open_stream(
        &mut backend,
        (&previous_request.device_id, previous_request.master_output),
        previous_request.sample_rate,
        previous_request.buffer_size,
        &mut rt_slot,
        &mut project_sr,
        &control,
    );

    let (mut stream, mut processor_return) = match open_res {
        Ok(opened) => opened,
        Err(e) => {
            let startup_error = format!("Audio output unavailable: {e}");
            update_status(&control.status, "transport_only", startup_error.clone());
            drop(rt_slot);
            drop(backend);
            drop(control);
            serve_after_output_startup_failure(receiver, &previous_request, &startup_error);
            return;
        }
    };

    let mut last_backend_xruns = 0;
    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(AudioHostMessage::Stop) => {
                let _ = stream.stop();
                break;
            }
            Ok(AudioHostMessage::Reconfigure {
                output,
                response,
                skip_if_unchanged,
            }) => {
                // Compare the request that opened the running stream. A fallback
                // device, mapping, rate or callback size must not force a reopen
                // on a period-only save. An explicit reapply still retries them.
                if previous_request.can_skip_reconfigure(&output, skip_if_unchanged) {
                    let _ = response.send(Ok(()));
                    continue;
                }
                // Reopening the device pauses callbacks, not the timeline's play
                // state. A stop here changes the transport identity before the
                // shared sandbox graph can quiesce and permanently blocks adoption.
                let _ = stream.stop();
                drop(stream);
                rt_slot = processor_return.recv().ok();
                if rt_slot.is_none() {
                    let _ = response.send(Err("audio processor handoff failed".to_owned()));
                    break;
                }

                let open_res = open_stream(
                    &mut backend,
                    (&output.device_id, output.master_output),
                    output.sample_rate,
                    output.buffer_size,
                    &mut rt_slot,
                    &mut project_sr,
                    &control,
                );

                match open_res {
                    Ok((new_stream, new_return)) => {
                        last_backend_xruns = 0;
                        stream = new_stream;
                        processor_return = new_return;

                        previous_request = output;

                        let _ = response.send(Ok(()));
                    }
                    Err(err) => {
                        update_status(
                            &control.status,
                            "running",
                            format!("Reconfiguration failed: {err}. Rolling back..."),
                        );

                        let rollback_res = open_stream(
                            &mut backend,
                            (&previous_request.device_id, previous_request.master_output),
                            previous_request.sample_rate,
                            previous_request.buffer_size,
                            &mut rt_slot,
                            &mut project_sr,
                            &control,
                        );

                        match rollback_res {
                            Ok((fallback_stream, fallback_return)) => {
                                last_backend_xruns = 0;
                                stream = fallback_stream;
                                processor_return = fallback_return;
                                let _ = response.send(Err(format!(
                                    "Reconfiguration failed: {err}. Rolled back to previous settings."
                                )));
                            }
                            Err(rb_err) => {
                                update_status(
                                    &control.status,
                                    "transport_only",
                                    format!(
                                        "Audio output completely broken. Rollback failed: {rb_err}"
                                    ),
                                );
                                let _ = response.send(Err(format!(
                                    "Critical error: Reconfiguration failed ({err}) and rollback failed ({rb_err})."
                                )));
                                break;
                            }
                        }
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(frames) = stream.actual_callback_frames() {
                    record_callback_buffer(&control.status, frames);
                }
                for event in stream.poll_events() {
                    if let BackendEvent::CallbackTiming(timing) = event {
                        let _ = control.service.record_callback_timing(timing);
                        let new_xruns = timing.xrun_count.saturating_sub(last_backend_xruns);
                        last_backend_xruns = timing.xrun_count;
                        if new_xruns > 0 {
                            record_event(
                                &control.status,
                                BackendEvent::StreamError {
                                    kind: float_engine::AudioErrorKind::Xrun,
                                    message: format!(
                                        "audio callback deadline missed {new_xruns} times"
                                    ),
                                },
                            );
                        }
                    }
                    record_event(&control.status, event);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let _ = stream.stop();
                break;
            }
        }
    }
}

/// Real-time-paced null backend: one block per `buffer_size / sample_rate` seconds.
///
/// Reconfiguration only changes the pacing parameters; there is no device to reopen.
fn run_null_audio_host(
    mut rt: RtProcessor,
    initial_sample_rate: u32,
    initial_buffer_size: u32,
    receiver: mpsc::Receiver<AudioHostMessage>,
    status: Arc<Mutex<BackendStatusView>>,
    service: Arc<EngineServiceThread>,
) {
    let mut sample_rate = initial_sample_rate.max(1);
    let mut buffer_size = initial_buffer_size.clamp(1, MAX_PROCESS_BLOCK_FRAMES as u32);
    let mut block = vec![0.0_f32; buffer_size as usize * STEREO];
    // Same rule as the device path: pace the graph at the rate it was compiled
    // for, resampling the project first when the requested rate differs.
    let mut project_sr = graph_sample_rate(&service, sample_rate);
    if sample_rate != project_sr {
        match service.update_sample_rate(sample_rate) {
            Ok(_) => project_sr = sample_rate,
            Err(error) => {
                record_event(
                    &status,
                    BackendEvent::StreamError {
                        kind: float_engine::AudioErrorKind::UnsupportedConfiguration,
                        message: format!(
                            "Graph recompilation failed: {error}; pacing at {project_sr} Hz"
                        ),
                    },
                );
                sample_rate = project_sr;
            }
        }
    }
    let apply_status = |sample_rate: u32, buffer_size: u32| {
        set_sr_mode_and_actual(
            &status,
            "running",
            format!("Null backend paced at {sample_rate} Hz / {buffer_size} frames (no device)"),
            SrModeView {
                is_resampled: false,
                device_sr: sample_rate,
                project_sr: sample_rate,
            },
            Some(sample_rate),
            Some(buffer_size),
        );
    };
    apply_status(sample_rate, buffer_size);
    let null_control = AudioHostControl {
        status: Arc::clone(&status),
        service: Arc::clone(&service),
    };
    let _ = apply_plugin_block_frames(&null_control, buffer_size as usize);
    let mut deadline = std::time::Instant::now();
    loop {
        let budget = Duration::from_secs_f64(f64::from(buffer_size) / f64::from(sample_rate));
        match receiver.try_recv() {
            Ok(AudioHostMessage::Stop) | Err(mpsc::TryRecvError::Disconnected) => break,
            Ok(AudioHostMessage::Reconfigure {
                output,
                response,
                skip_if_unchanged,
            }) => {
                // Match the device path: a backend change is not a transport
                // command. Keep the sandbox's frozen transport identity continuous.
                let next_sr = output.sample_rate.max(1);
                let next_buffer = output.buffer_size.clamp(1, MAX_PROCESS_BLOCK_FRAMES as u32);
                if skip_if_unchanged && next_sr == sample_rate && next_buffer == buffer_size {
                    let _ = response.send(Ok(()));
                    continue;
                }
                if next_sr != project_sr {
                    match service.update_sample_rate(next_sr) {
                        Ok(_) => project_sr = next_sr,
                        Err(error) => {
                            let _ =
                                response.send(Err(format!("Graph recompilation failed: {error}")));
                            continue;
                        }
                    }
                }
                if let Err(error) = apply_plugin_block_frames(&null_control, next_buffer as usize) {
                    let _ = response.send(Err(error));
                    continue;
                }
                sample_rate = next_sr;
                buffer_size = next_buffer;
                block.resize(buffer_size as usize * STEREO, 0.0);
                apply_status(sample_rate, buffer_size);
                let _ = response.send(Ok(()));
                deadline = std::time::Instant::now();
                continue;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
        let started = std::time::Instant::now();
        rt.process(&mut block);
        let elapsed = started.elapsed();
        if elapsed > budget {
            record_event(
                &status,
                BackendEvent::StreamError {
                    kind: float_engine::AudioErrorKind::Xrun,
                    message: format!(
                        "null backend block overran its budget: {elapsed:?} > {budget:?}"
                    ),
                },
            );
        }
        deadline += budget;
        let now = std::time::Instant::now();
        if now < deadline {
            std::thread::sleep(deadline - now);
        } else if now - deadline > budget * 4 {
            // A device would have underrun here rather than replaying the missed blocks.
            // Resynchronize (dropping the backlog) and record it as an xrun so agents see it.
            record_event(
                &status,
                BackendEvent::StreamError {
                    kind: float_engine::AudioErrorKind::Xrun,
                    message: format!(
                        "null backend fell {:?} behind real time; resynchronized",
                        now - deadline
                    ),
                },
            );
            deadline = now;
        }
    }
}

/// Returns the rate the current graph was compiled for, or `fallback` when the
/// Service thread cannot answer.
fn graph_sample_rate(service: &EngineServiceThread, fallback: u32) -> u32 {
    service
        .snapshot()
        .map(|snapshot| snapshot.project().meta().sample_rate())
        .unwrap_or(fallback)
}

fn open_stream(
    backend: &mut CpalBackend,
    output_target: (&Option<String>, MasterOutputMapping),
    sample_rate: u32,
    buffer_size: u32,
    rt_slot: &mut Option<RtProcessor>,
    project_sr: &mut u32,
    control: &AudioHostControl,
) -> Result<(CpalOutputStream, mpsc::Receiver<RtProcessor>), String> {
    let (device_id, master_output) = output_target;
    let resolved_device_id = if let Some(id) = device_id {
        let exists = backend
            .enumerate_devices()
            .map(|devices| devices.iter().any(|d| d.id == *id))
            .unwrap_or(false);
        if exists {
            Some(id.clone())
        } else {
            update_status(
                &control.status,
                "running",
                format!(
                    "Warning: Configured device '{}' not found. Falling back to default output.",
                    id
                ),
            );
            None
        }
    } else {
        None
    };

    // Recompile before the callback is built so the output resampler bridges
    // the rate the graph actually renders at. If the project cannot be
    // resampled, keep rendering at its own rate rather than losing all output.
    let mut rate_fallback = None;
    let sample_rate = if sample_rate == *project_sr {
        sample_rate
    } else {
        match control.service.update_sample_rate(sample_rate) {
            Ok(_) => {
                *project_sr = sample_rate;
                sample_rate
            }
            Err(error) => {
                rate_fallback = Some(format!(
                    "{sample_rate} Hz not applied ({error}); rendering at {} Hz",
                    *project_sr
                ));
                *project_sr
            }
        }
    };

    let device_caps = backend
        .query_capabilities(resolved_device_id.as_deref())
        .map_err(|e| e.to_string())?;
    let device_sr = device_caps.default_sample_rate.unwrap_or(sample_rate);
    let requested_buffer_size = buffer_size;
    let buffer_size = backend
        .output_block_size(&StreamRequest {
            device_id: resolved_device_id.clone(),
            sample_rate: device_sr,
            channels: 2,
            master_output,
            block_size: buffer_size,
            sample_format: None,
            max_callback_frames: MIN_CALLBACK_CAPACITY_FRAMES,
        })
        .map_err(|error| error.to_string())?;

    let processor = rt_slot
        .take()
        .ok_or_else(|| "audio processor is unavailable during stream handoff".to_owned())?;
    let (return_sender, return_receiver) = mpsc::sync_channel(1);
    let mut lease = ProcessorLease {
        processor: Some(processor),
        return_sender,
    };
    let activated = Arc::new(AtomicBool::new(false));
    let callback_activated = Arc::clone(&activated);
    let rt_inner_cb: RtCallback = Box::new(move |output: &mut [f32]| {
        if callback_activated.load(Ordering::Acquire) {
            lease.process(output);
        } else {
            output.fill(0.0);
        }
    });
    let rt_inner_cb = build_chunked_callback(rt_inner_cb);

    let chunk_frames = usize::try_from(buffer_size)
        .unwrap_or(MAX_PROCESS_BLOCK_FRAMES)
        .clamp(1, MAX_PROCESS_BLOCK_FRAMES);
    let (callback, engine_frames) = if device_sr != sample_rate {
        build_resampled_callback(rt_inner_cb, sample_rate, device_sr, chunk_frames)?
    } else {
        (rt_inner_cb, chunk_frames)
    };

    let req = StreamRequest {
        device_id: resolved_device_id,
        sample_rate: device_sr,
        channels: 2,
        master_output,
        block_size: buffer_size,
        sample_format: None,
        max_callback_frames: usize::try_from(buffer_size)
            .unwrap_or(usize::MAX)
            .max(MIN_CALLBACK_CAPACITY_FRAMES),
    };

    let stream = match backend.open_output(req, callback) {
        Ok(stream) => stream,
        Err(error) => {
            *rt_slot = return_receiver.recv().ok();
            return Err(error.to_string());
        }
    };
    if let Err(error) = stream.start() {
        drop(stream);
        *rt_slot = return_receiver.recv().ok();
        return Err(error.to_string());
    }

    if let Err(error) = apply_plugin_block_frames(control, engine_frames) {
        let _ = stream.stop();
        drop(stream);
        *rt_slot = return_receiver.recv().ok();
        return Err(error);
    }
    activated.store(true, Ordering::Release);

    let detail = if device_sr != sample_rate {
        format!("Resampled {sample_rate} Hz → {device_sr} Hz output active")
    } else {
        format!("Native {sample_rate} Hz output active")
    };

    let detail = if stream.mapping_fallback() {
        format!(
            "{detail}; Warning: requested output channels unavailable; using first available channels"
        )
    } else {
        detail
    };

    let detail = match rate_fallback {
        Some(fallback) => format!("{detail}; {fallback}"),
        None => detail,
    };

    let detail = if buffer_size != requested_buffer_size {
        format!(
            "{detail}; buffer adjusted {requested_buffer_size} → {buffer_size} frames for device"
        )
    } else {
        detail
    };

    set_sr_mode_and_actual(
        &control.status,
        "running",
        detail,
        SrModeView {
            is_resampled: device_sr != sample_rate,
            device_sr,
            project_sr: sample_rate,
        },
        Some(device_sr),
        Some(buffer_size),
    );

    Ok((stream, return_receiver))
}

/// Wraps a project-rate callback for a device running at another rate.
///
/// The resampler emits `chunk_frames` device frames per engine call. With the
/// chunk equal to the device buffer, each device callback renders the engine
/// once, so a sandboxed plug-in always has a full callback period before its
/// next block. Returns the callback and the most project-rate frames one engine
/// call can render.
fn build_resampled_callback(
    mut rt_callback: RtCallback,
    project_sr: u32,
    device_sr: u32,
    chunk_frames: usize,
) -> Result<(RtCallback, usize), String> {
    let chunk_frames = chunk_frames.max(1);
    let mut resampler = FftFixedOut::<f32>::new(
        project_sr as usize,
        device_sr as usize,
        chunk_frames,
        2,
        STEREO,
    )
    .map_err(|error| format!("Resampler init failed: {error}"))?;

    let input_max = resampler.input_frames_max();
    let mut interleaved_in = vec![0f32; input_max * STEREO];
    let mut planar_in: Vec<Vec<f32>> = (0..STEREO).map(|_| vec![0f32; input_max]).collect();
    let mut planar_out: Vec<Vec<f32>> = (0..STEREO).map(|_| vec![0f32; chunk_frames]).collect();
    let mut pending_offset = chunk_frames;
    let mut pending_frames = chunk_frames;

    let callback: RtCallback = Box::new(move |output: &mut [f32]| {
        if !output.len().is_multiple_of(STEREO) {
            output.fill(0.0);
            return;
        }

        let output_frames = output.len() / STEREO;
        let mut written_frames = 0;
        while written_frames < output_frames {
            if pending_offset >= pending_frames {
                let input_frames = resampler.input_frames_next();
                rt_callback(&mut interleaved_in[..input_frames * STEREO]);
                for ch in 0..STEREO {
                    for frame in 0..input_frames {
                        planar_in[ch][frame] = interleaved_in[frame * STEREO + ch];
                    }
                }
                let Ok((_, produced_frames)) =
                    resampler.process_into_buffer(&planar_in, &mut planar_out, None)
                else {
                    output[written_frames * STEREO..].fill(0.0);
                    return;
                };
                if produced_frames == 0 {
                    output[written_frames * STEREO..].fill(0.0);
                    return;
                }
                pending_offset = 0;
                pending_frames = produced_frames;
            }

            let copied_frames =
                (pending_frames - pending_offset).min(output_frames - written_frames);
            for frame in 0..copied_frames {
                for ch in 0..STEREO {
                    output[(written_frames + frame) * STEREO + ch] =
                        planar_out[ch][pending_offset + frame];
                }
            }
            pending_offset += copied_frames;
            written_frames += copied_frames;
        }
    });
    Ok((callback, input_max))
}

/// Admits a block-size candidate before the host commits its new configuration.
/// Failure is reported to the caller as well as the backend event history.
fn apply_plugin_block_frames(control: &AudioHostControl, frames: usize) -> Result<(), String> {
    let result = match control.service.set_plugin_block_frames(frames) {
        Ok(Ok(_)) => return Ok(()),
        Ok(Err(_)) => format!(
            "plug-in block size {frames} cannot be admitted; previous audio configuration retained"
        ),
        Err(_) => "audio service unavailable during block size update".to_owned(),
    };
    // A vendor error can contain private state paths; report only the fact.
    record_event(
        &control.status,
        BackendEvent::StreamError {
            kind: float_engine::AudioErrorKind::UnsupportedConfiguration,
            message: result.clone(),
        },
    );
    Err(result)
}

fn build_chunked_callback(mut callback: RtCallback) -> RtCallback {
    Box::new(move |output: &mut [f32]| {
        if !output.len().is_multiple_of(STEREO) {
            output.fill(0.0);
            return;
        }
        for chunk in output.chunks_mut(MAX_PROCESS_BLOCK_FRAMES * STEREO) {
            callback(chunk);
        }
    })
}

fn update_status(status: &Arc<Mutex<BackendStatusView>>, state: &str, detail: String) {
    if let Ok(mut s) = status.lock() {
        s.state = state.to_owned();
        s.detail = detail;
    }
}

fn set_sr_mode_and_actual(
    status: &Arc<Mutex<BackendStatusView>>,
    state: &str,
    detail: String,
    sr_mode: SrModeView,
    actual_sample_rate: Option<u32>,
    actual_buffer_size: Option<u32>,
) {
    if let Ok(mut s) = status.lock() {
        s.state = state.to_owned();
        s.detail = detail;
        s.sr_mode = sr_mode;
        s.actual_sample_rate = actual_sample_rate;
        s.actual_buffer_size = actual_buffer_size;
    }
}

fn record_event(status: &Arc<Mutex<BackendStatusView>>, event: BackendEvent) {
    // Continuous timing belongs to runtime_metrics, not the user event history.
    // Publishing it every 100 ms otherwise evicts actionable device/errors.
    if matches!(event, BackendEvent::CallbackTiming(_)) {
        return;
    }
    if let Ok(mut s) = status.lock() {
        const EVENT_HISTORY_LIMIT: usize = 20;
        if s.events.len() >= EVENT_HISTORY_LIMIT {
            let discarded = s.events.len() - EVENT_HISTORY_LIMIT + 1;
            s.events.drain(..discarded);
        }
        s.events.push(format!("{event:?}"));
    }
}

fn record_callback_buffer(status: &Arc<Mutex<BackendStatusView>>, frames: u32) {
    if frames == 0 {
        return;
    }
    if let Ok(mut current) = status.lock()
        && (current.actual_buffer_size != Some(frames)
            || !current.detail.contains("; observed callback "))
    {
        current.actual_buffer_size = Some(frames);
        let base = current
            .detail
            .split("; observed callback ")
            .next()
            .unwrap_or_default();
        current.detail = format!("{base}; observed callback {frames} frames");
    }
}

#[cfg(test)]
mod tests {
    fn output_request() -> OutputRequest {
        OutputRequest {
            device_id: None,
            master_output: MasterOutputMapping::default(),
            sample_rate: 48_000,
            buffer_size: 256,
        }
    }

    #[test]
    fn input_period_apply_compares_each_output_request_field() {
        let initial = output_request();
        assert!(initial.can_skip_reconfigure(&initial, true));
        assert!(!initial.can_skip_reconfigure(&initial, false));
        let changed_requests = [
            OutputRequest {
                device_id: Some("other-device".into()),
                ..output_request()
            },
            OutputRequest {
                master_output: MasterOutputMapping {
                    mode: float_engine::MasterOutputMode::Mono,
                    ..initial.master_output
                },
                ..output_request()
            },
            OutputRequest {
                master_output: MasterOutputMapping {
                    first_channel: 3,
                    ..initial.master_output
                },
                ..output_request()
            },
            OutputRequest {
                sample_rate: 96_000,
                ..output_request()
            },
            OutputRequest {
                buffer_size: 128,
                ..output_request()
            },
        ];
        for changed in changed_requests {
            assert!(!initial.can_skip_reconfigure(&changed, true), "{changed:?}");
        }
    }

    #[test]
    fn input_period_apply_after_initial_output_failure_preserves_real_errors() {
        let (sender, receiver) = mpsc::channel();
        let startup_error = "Audio output unavailable: test startup error";
        let host = AudioHost {
            sender,
            thread: Some(std::thread::spawn(move || {
                serve_after_output_startup_failure(receiver, &output_request(), startup_error);
            })),
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let mut saved = serde_json::to_value(crate::settings::AppSettings::default()).unwrap();
        let apply = |payload: &serde_json::Value, apply_audio: bool| {
            let settings: crate::settings::AppSettings =
                serde_json::from_value(payload.clone()).unwrap();
            crate::settings::update_panel_settings_with_audio(&path, &settings, |changed| {
                if apply_audio {
                    host.reconfigure(
                        OutputRequest {
                            buffer_size: settings.audio.buffer_size.unwrap_or(256),
                            ..output_request()
                        },
                        changed,
                    )?;
                }
                Ok(())
            })
        };

        saved["audio"]["input_period_frames"] = serde_json::json!(512);
        assert_eq!(apply(&saved, true), Ok(()));
        assert_eq!(apply(&saved, true), Err(startup_error.to_owned()));

        saved["audio"]["buffer_size"] = serde_json::json!(128);
        assert_eq!(apply(&saved, false), Ok(()));
        let mut requested = saved.clone();
        requested["audio"]["input_period_frames"] = serde_json::json!(1024);
        assert_eq!(apply(&requested, true), Err(startup_error.to_owned()));
        assert_eq!(
            serde_json::to_value(crate::settings::load_settings(&path).unwrap()).unwrap(),
            saved,
        );
    }

    #[test]
    fn input_period_apply_does_not_accept_an_unexpected_host_disconnect() {
        let (sender, receiver) = mpsc::channel();
        drop(receiver);
        let host = AudioHost {
            sender,
            thread: None,
        };
        assert!(host.reconfigure(output_request(), true).is_err());
    }

    #[test]
    fn buffer_reconfiguration_preserves_playing_transport_with_master_latency() {
        const CHILD: &str = "FLOAT_BUFFER_SWITCH_LOCAL_TENANT";
        if std::env::var_os(CHILD).is_none() {
            // Isolate the control-plane regression from child scheduling and
            // inherited host overrides. The existing deterministic tenant falls
            // back locally when its explicitly selected executable cannot start.
            let invalid_host = tempfile::NamedTempFile::new().unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["runtime::tests::buffer_reconfiguration_preserves_playing_transport_with_master_latency", "--exact", "--nocapture"])
                .env(CHILD, "1")
                .env("FLOAT_PLUGIN_HOST_PATH", invalid_host.path())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn().unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            loop {
                if child.try_wait().unwrap().is_some() {
                    break;
                }
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("isolated buffer-switch regression timed out");
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }
        use float_core::{
            AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement,
            CommandBus, Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode,
            MixerState, PluginBackendKind, PluginId, Project, ProjectId, ProjectMeta, SampleTime,
            StretchMode, TempoMap, TimeSignature, Track, TrackId, TrackKind, TrackMixState,
        };
        use float_engine::EngineService;
        use std::collections::HashMap;
        use uuid::Uuid;

        let master_id = TrackId::from_uuid(Uuid::from_u128(1));
        let master = Track::from_parts(
            master_id,
            TrackKind::Master,
            "Master",
            vec![],
            vec![EffectInstance::new(
                InstanceId::from_uuid(Uuid::from_u128(2)),
                PluginId {
                    backend: PluginBackendKind::Vst3,
                    id: "dev.floatdaw.sandbox-gain-test".into(),
                },
                "latency-fixture",
                1344,
            )],
            vec![],
            TrackMixState::default(),
        );
        let media_id = MediaId::from_uuid(Uuid::from_u128(4));
        let clip = Clip::new(
            ClipId::from_uuid(Uuid::from_u128(5)),
            ClipPlacement::Absolute {
                start: SampleTime::ZERO,
            },
            ClipExtent::samples(480_000).unwrap(),
            ClipContent::Audio(
                AudioClipContent::new(media_id, SampleTime::ZERO, 480_000, StretchMode::None)
                    .unwrap(),
            ),
            ClipFades::default(),
            Db::UNITY,
        )
        .unwrap();
        let source = Track::from_parts(
            TrackId::from_uuid(Uuid::from_u128(6)),
            TrackKind::Audio,
            "constant",
            vec![clip],
            vec![],
            vec![],
            TrackMixState::default(),
        );
        let project = Project::new(
            ProjectMeta::new(
                1,
                ProjectId::from_uuid(Uuid::from_u128(3)),
                48_000,
                TempoMap::constant(48_000, 120.0).unwrap(),
                TimeSignature::new(4, 4).unwrap(),
            )
            .unwrap(),
            vec![source, master],
            MixerState::new(Some(master_id)),
            vec![MediaAsset::new(
                media_id,
                None,
                "media/constant.wav",
                "constant",
                MediaStorageMode::CopiedOriginal,
            )],
        )
        .unwrap();
        let media = HashMap::from([(
            media_id,
            float_media::MediaBuffer::new(Arc::<[f32]>::from(vec![0.25; 480_000]), 1, 48_000)
                .unwrap(),
        )]);
        let mut engine = EngineService::new(CommandBus::new(project), media, 64).unwrap();
        engine.set_plugin_block_frames(256).unwrap();
        let (service, rt) = EngineServiceThread::spawn(engine).unwrap();
        let service = Arc::new(service);
        let status = Arc::new(Mutex::new(BackendStatusView::default()));
        let host = AudioHost::start(
            rt,
            AudioMode::Null,
            (None, MasterOutputMapping::default()),
            48_000,
            256,
            Arc::clone(&status),
            Arc::clone(&service),
        );
        let transport = service.transport();
        transport.play();
        let wait_for_progress = || {
            let start = transport.position();
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while transport.position() < start.saturating_add(4096)
                && std::time::Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                transport.is_playing(),
                "audio reconfiguration must not issue a stop"
            );
            assert!(
                transport.position() > start,
                "playing transport must advance"
            );
        };
        wait_for_progress();
        for frames in [128, 512, 256] {
            eprintln!("reconfigure to {frames}, position={}", transport.position());
            host.reconfigure(
                OutputRequest {
                    buffer_size: frames,
                    ..output_request()
                },
                false,
            )
            .unwrap();
            // Reproduce the reported playing=true/frozen state even if an old
            // AudioHost incorrectly stopped playback during reconfiguration.
            assert!(transport.play());
            wait_for_progress();
            assert_eq!(status.lock().unwrap().actual_buffer_size, Some(frames));
        }
        drop(host);
        service.shutdown_shared().unwrap();
    }

    #[test]
    fn observed_callback_size_replaces_nominal_status_without_growing_detail() {
        let status = Arc::new(Mutex::new(super::BackendStatusView {
            actual_buffer_size: Some(960),
            detail: "Native 48000 Hz output active".into(),
            ..Default::default()
        }));
        super::record_callback_buffer(&status, 256);
        super::record_callback_buffer(&status, 480);
        super::record_callback_buffer(&status, 0);
        let status = status.lock().unwrap();
        assert_eq!(status.actual_buffer_size, Some(480));
        assert_eq!(
            status.detail,
            "Native 48000 Hz output active; observed callback 480 frames"
        );
    }

    #[test]
    fn observed_callback_is_identified_even_when_it_matches_requested_size() {
        let status = Arc::new(Mutex::new(super::BackendStatusView {
            actual_buffer_size: Some(1024),
            detail: "Native 96000 Hz output active".into(),
            ..Default::default()
        }));
        super::record_callback_buffer(&status, 1024);
        super::record_callback_buffer(&status, 1024);
        let status = status.lock().unwrap();
        assert_eq!(status.actual_buffer_size, Some(1024));
        assert_eq!(
            status.detail,
            "Native 96000 Hz output active; observed callback 1024 frames"
        );
    }
    use std::sync::{Arc, Mutex};

    #[test]
    fn healthy_timing_updates_do_not_evict_actionable_audio_events() {
        let status = Arc::new(Mutex::new(super::BackendStatusView::default()));
        super::record_event(
            &status,
            float_engine::BackendEvent::StreamError {
                kind: float_engine::AudioErrorKind::DeviceUnavailable,
                message: "output disconnected".into(),
            },
        );
        for sequence in 1..=100 {
            super::record_event(
                &status,
                float_engine::BackendEvent::CallbackTiming(float_engine::CallbackTimingSummary {
                    total_measurement_count: sequence,
                    ..Default::default()
                }),
            );
        }
        let events = &status.lock().unwrap().events;
        assert_eq!(events.len(), 1);
        assert!(events[0].contains("output disconnected"));
    }

    #[test]
    fn backend_event_history_retains_new_errors_after_timing_history_fills() {
        let status = Arc::new(Mutex::new(super::BackendStatusView::default()));
        for frames in 0..25 {
            super::record_event(
                &status,
                float_engine::BackendEvent::CallbackBufferTooLarge {
                    maximum_frames: frames,
                },
            );
        }
        let status = status.lock().unwrap();
        assert_eq!(status.events.len(), 20);
        assert!(status.events[0].contains("maximum_frames: 5"));
        assert!(status.events[19].contains("maximum_frames: 24"));
    }

    use super::*;

    #[test]
    fn chunked_callback_keeps_engine_blocks_within_scratch_capacity() {
        let observed = Arc::new(Mutex::new(Vec::new()));
        let callback_observed = Arc::clone(&observed);
        let callback: RtCallback = Box::new(move |output| {
            callback_observed.lock().unwrap().push(output.len());
            output.fill(0.25);
        });
        let mut callback = build_chunked_callback(callback);
        let frames = MAX_PROCESS_BLOCK_FRAMES + 128;
        let mut output = vec![0.0; frames * STEREO];

        callback(&mut output);

        assert_eq!(
            *observed.lock().unwrap(),
            vec![MAX_PROCESS_BLOCK_FRAMES * STEREO, 128 * STEREO]
        );
        assert!(output.iter().all(|sample| *sample == 0.25));
    }

    #[test]
    fn resampled_callback_renders_the_engine_once_per_device_buffer() {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let observed = Arc::clone(&calls);
        let callback: RtCallback = Box::new(move |output| {
            observed.lock().unwrap().push(output.len() / STEREO);
            output.fill(0.25);
        });
        let (mut callback, engine_frames) =
            build_resampled_callback(callback, 48_000, 44_100, 512).unwrap();
        let mut output = vec![0.0; 512 * STEREO];
        for _ in 0..8 {
            callback(&mut output);
        }
        let calls = calls.lock().unwrap();
        assert_eq!(calls.len(), 8, "one engine render per device callback");
        assert!(calls.iter().all(|frames| *frames <= engine_frames));
    }

    #[test]
    fn resampled_callback_fills_a_wasapi_sized_buffer() {
        let callback: RtCallback = Box::new(|output| output.fill(0.5));
        let (mut callback, _) = build_resampled_callback(callback, 48_000, 96_000, 256).unwrap();
        let mut output = vec![f32::NAN; 960 * STEREO];

        callback(&mut output);

        assert!(output.iter().all(|sample| sample.is_finite()));
    }
}
