use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use float_engine::{
    AudioBackendAdapter, AudioOutputStream, BackendEvent, CpalBackend, CpalOutputStream,
    EngineServiceThread, RtCallback, RtProcessor, StreamRequest,
};
use float_tools::{HttpAuthRegistry, StreamableHttpHandle, ToolApiBackend, serve_streamable_http};
use rubato::{FftFixedOut, Resampler};

use crate::facade::{BackendStatusView, SrModeView};

const BLOCK_FRAMES: u32 = 256;
const STEREO: usize = 2;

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

/// Messages sent to the background AudioHost thread to control its lifecycle or reconfigure.
pub enum AudioHostMessage {
    Stop,
    Reconfigure {
        device_id: Option<String>,
        sample_rate: u32,
        buffer_size: u32,
        response: mpsc::SyncSender<Result<(), String>>,
    },
}

pub struct AudioHost {
    sender: mpsc::Sender<AudioHostMessage>,
    thread: Option<JoinHandle<()>>,
}

struct AudioHostControl {
    status: Arc<Mutex<BackendStatusView>>,
    service: Arc<EngineServiceThread>,
}

impl AudioHost {
    pub fn start(
        rt: RtProcessor,
        device_id: Option<String>,
        sample_rate: u32,
        buffer_size: u32,
        status: Arc<Mutex<BackendStatusView>>,
        service: Arc<EngineServiceThread>,
    ) -> Self {
        let (sender, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("float-audio-host".to_owned())
            .spawn(move || {
                run_audio_host(
                    rt,
                    device_id,
                    sample_rate,
                    buffer_size,
                    receiver,
                    status,
                    service,
                )
            })
            .ok();
        Self { sender, thread }
    }

    pub fn reconfigure(
        &self,
        device_id: Option<String>,
        sample_rate: u32,
        buffer_size: u32,
    ) -> Result<(), String> {
        let (response, rx) = mpsc::sync_channel(1);
        self.sender
            .send(AudioHostMessage::Reconfigure {
                device_id,
                sample_rate,
                buffer_size,
                response,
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

#[allow(unused_assignments)]
fn run_audio_host(
    rt: RtProcessor,
    initial_device_id: Option<String>,
    initial_sample_rate: u32,
    initial_buffer_size: u32,
    receiver: mpsc::Receiver<AudioHostMessage>,
    status: Arc<Mutex<BackendStatusView>>,
    service: Arc<EngineServiceThread>,
) {
    let mut backend = CpalBackend::new();
    let control = AudioHostControl { status, service };

    let rt_shared = Arc::new(Mutex::new(rt));

    let mut current_device_id = initial_device_id;
    let mut current_sample_rate = initial_sample_rate;
    let mut current_buffer_size = initial_buffer_size;

    let mut prev_device_id = current_device_id.clone();
    let mut prev_sr = current_sample_rate;
    let mut prev_buffer_size = current_buffer_size;

    let mut project_sr = current_sample_rate;

    let open_res = open_stream(
        &mut backend,
        &current_device_id,
        current_sample_rate,
        current_buffer_size,
        &rt_shared,
        &mut project_sr,
        &control,
    );

    let mut stream = match open_res {
        Ok(s) => s,
        Err(e) => {
            update_status(
                &control.status,
                "transport_only",
                format!("Audio output unavailable: {e}"),
            );
            return;
        }
    };

    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(AudioHostMessage::Stop) => {
                let _ = stream.stop();
                break;
            }
            Ok(AudioHostMessage::Reconfigure {
                device_id,
                sample_rate,
                buffer_size,
                response,
            }) => {
                control.service.transport().stop();
                let _ = stream.stop();
                drop(stream);

                let open_res = open_stream(
                    &mut backend,
                    &device_id,
                    sample_rate,
                    buffer_size,
                    &rt_shared,
                    &mut project_sr,
                    &control,
                );

                match open_res {
                    Ok(new_stream) => {
                        stream = new_stream;

                        current_device_id = device_id.clone();
                        current_sample_rate = sample_rate;
                        current_buffer_size = buffer_size;

                        prev_device_id = current_device_id.clone();
                        prev_sr = current_sample_rate;
                        prev_buffer_size = current_buffer_size;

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
                            &prev_device_id,
                            prev_sr,
                            prev_buffer_size,
                            &rt_shared,
                            &mut project_sr,
                            &control,
                        );

                        match rollback_res {
                            Ok(fallback_stream) => {
                                stream = fallback_stream;
                                current_device_id = prev_device_id.clone();
                                current_sample_rate = prev_sr;
                                current_buffer_size = prev_buffer_size;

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
                for event in stream.poll_events() {
                    if let BackendEvent::CallbackTiming(timing) = event {
                        let _ = control.service.record_callback_timing(timing);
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

fn open_stream(
    backend: &mut CpalBackend,
    device_id: &Option<String>,
    sample_rate: u32,
    buffer_size: u32,
    rt_shared: &Arc<Mutex<RtProcessor>>,
    project_sr: &mut u32,
    control: &AudioHostControl,
) -> Result<CpalOutputStream, String> {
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

    if sample_rate != *project_sr {
        control
            .service
            .update_sample_rate(sample_rate)
            .map_err(|e| format!("Graph recompilation failed: {e}"))?;
        *project_sr = sample_rate;
    }

    let device_caps = backend
        .query_capabilities(resolved_device_id.as_deref())
        .map_err(|e| e.to_string())?;
    let device_sr = device_caps.default_sample_rate.unwrap_or(sample_rate);

    let rt_shared_inner = Arc::clone(rt_shared);
    let rt_inner_cb = Box::new(move |output: &mut [f32]| {
        if let Ok(mut rt) = rt_shared_inner.try_lock() {
            rt.process(output);
        } else {
            output.fill(0.0);
        }
    });

    let callback = if device_sr != sample_rate {
        build_resampled_callback(rt_inner_cb, sample_rate, device_sr)?
    } else {
        rt_inner_cb
    };

    let req = StreamRequest {
        device_id: resolved_device_id,
        sample_rate: device_sr,
        channels: 2,
        block_size: buffer_size,
        sample_format: None,
        max_callback_frames: buffer_size as usize,
    };

    let stream = backend
        .open_output(req, callback)
        .map_err(|e| e.to_string())?;
    stream.start().map_err(|e| e.to_string())?;

    let detail = if device_sr != sample_rate {
        format!("Resampled {sample_rate} Hz → {device_sr} Hz output active")
    } else {
        format!("Native {sample_rate} Hz output active")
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

    Ok(stream)
}

fn build_resampled_callback(
    mut rt_callback: RtCallback,
    project_sr: u32,
    device_sr: u32,
) -> Result<RtCallback, String> {
    let mut resampler = FftFixedOut::<f32>::new(
        project_sr as usize,
        device_sr as usize,
        BLOCK_FRAMES as usize,
        2,
        STEREO,
    )
    .map_err(|error| format!("Resampler init failed: {error}"))?;

    let input_max = resampler.input_frames_max();
    let mut interleaved_in = vec![0f32; input_max * STEREO];
    let mut planar_in: Vec<Vec<f32>> = (0..STEREO).map(|_| vec![0f32; input_max]).collect();
    let mut planar_out: Vec<Vec<f32>> = (0..STEREO)
        .map(|_| vec![0f32; BLOCK_FRAMES as usize])
        .collect();

    Ok(Box::new(move |output: &mut [f32]| {
        let n = resampler.input_frames_next();
        rt_callback(&mut interleaved_in[..n * STEREO]);
        for ch in 0..STEREO {
            for f in 0..n {
                planar_in[ch][f] = interleaved_in[f * STEREO + ch];
            }
        }
        if resampler
            .process_into_buffer(&planar_in, &mut planar_out, None)
            .is_ok()
        {
            let out_frames = (output.len() / STEREO).min(BLOCK_FRAMES as usize);
            for f in 0..out_frames {
                for ch in 0..STEREO {
                    output[f * STEREO + ch] = planar_out[ch][f];
                }
            }
        }
    }))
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
    if let Ok(mut s) = status.lock() {
        s.events.push(format!("{event:?}"));
        s.events.truncate(20);
    }
}
