use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use float_engine::{
    AudioBackendAdapter, AudioOutputStream, BackendEvent, CpalBackend, RtCallback, RtProcessor,
    StreamRequest,
};
use rubato::{FftFixedOut, Resampler};

use crate::facade::{BackendStatusView, SrModeView};

const BLOCK_FRAMES: u32 = 256;
const STEREO: usize = 2;

pub struct AudioHost {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl AudioHost {
    pub fn start(rt: RtProcessor, sample_rate: u32, status: Arc<Mutex<BackendStatusView>>) -> Self {
        let (stop, receiver) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("float-audio-host".to_owned())
            .spawn(move || run_audio_host(rt, sample_rate, receiver, status))
            .ok();
        Self {
            stop: Some(stop),
            thread,
        }
    }
}

impl Drop for AudioHost {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_audio_host(
    rt: RtProcessor,
    project_sr: u32,
    receiver: mpsc::Receiver<()>,
    status: Arc<Mutex<BackendStatusView>>,
) {
    let mut backend = CpalBackend::new();

    // Query the device default SR before converting rt so we can choose the path without losing
    // ownership of the processor if native open_output would fail.
    let device_sr = backend
        .query_capabilities(None)
        .ok()
        .and_then(|caps| caps.default_sample_rate);

    // If the device reports a different default SR the project SR is unlikely to be accepted
    // by the driver; go straight to the rubato path.
    if device_sr.is_some_and(|d| d != project_sr) {
        let device_sr = device_sr.unwrap_or(project_sr);
        let callback = match build_resampled_callback(rt.into_callback(), project_sr, device_sr) {
            Ok(cb) => cb,
            Err(msg) => {
                update_status(&status, "transport_only", msg);
                return;
            }
        };
        open_and_run(
            &mut backend,
            device_sr,
            callback,
            &receiver,
            &status,
            SrModeView {
                is_resampled: true,
                device_sr,
                project_sr,
            },
            format!("Resampled {project_sr} Hz → {device_sr} Hz output active"),
        );
    } else {
        // Device SR matches (or is unknown); try native.
        open_and_run(
            &mut backend,
            project_sr,
            rt.into_callback(),
            &receiver,
            &status,
            SrModeView {
                is_resampled: false,
                device_sr: project_sr,
                project_sr,
            },
            format!("Native {project_sr} Hz output active"),
        );
    }
}

fn open_and_run(
    backend: &mut CpalBackend,
    sample_rate: u32,
    callback: RtCallback,
    receiver: &mpsc::Receiver<()>,
    status: &Arc<Mutex<BackendStatusView>>,
    sr_mode: SrModeView,
    detail: String,
) {
    let mut stream = match backend.open_output(StreamRequest::stereo(sample_rate, BLOCK_FRAMES), callback) {
        Ok(s) => s,
        Err(error) => {
            update_status(status, "transport_only", format!("Audio output unavailable: {error}"));
            return;
        }
    };
    if let Err(error) = stream.start() {
        update_status(status, "transport_only", format!("Audio output could not start: {error}"));
        return;
    }
    set_sr_mode(status, "running", detail, sr_mode);
    run_stream_loop(&mut stream, receiver, status);
    let _ = stream.stop();
}

/// Wraps an `RtCallback` with a rubato `FftFixedOut` resampler (project_sr → device_sr).
///
/// Pre-allocates all working buffers so the closure is alloc-free on every invocation.
fn build_resampled_callback(
    mut rt_callback: RtCallback,
    project_sr: u32,
    device_sr: u32,
) -> Result<RtCallback, String> {
    let mut resampler =
        FftFixedOut::<f32>::new(project_sr as usize, device_sr as usize, BLOCK_FRAMES as usize, 2, STEREO)
            .map_err(|error| format!("Resampler init failed: {error}"))?;

    let input_max = resampler.input_frames_max();
    // Interleaved project-SR buffer filled by the RT processor.
    let mut interleaved_in = vec![0f32; input_max * STEREO];
    // Planar input channels; rubato reads first input_frames_next() frames.
    let mut planar_in: Vec<Vec<f32>> = (0..STEREO).map(|_| vec![0f32; input_max]).collect();
    // Planar output channels; rubato writes exactly BLOCK_FRAMES frames.
    let mut planar_out: Vec<Vec<f32>> =
        (0..STEREO).map(|_| vec![0f32; BLOCK_FRAMES as usize]).collect();

    Ok(Box::new(move |output: &mut [f32]| {
        let n = resampler.input_frames_next();
        rt_callback(&mut interleaved_in[..n * STEREO]);
        for ch in 0..STEREO {
            for f in 0..n {
                planar_in[ch][f] = interleaved_in[f * STEREO + ch];
            }
        }
        // process_into_buffer does not allocate when planar_out is pre-sized.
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

fn run_stream_loop(
    stream: &mut impl AudioOutputStream,
    receiver: &mpsc::Receiver<()>,
    status: &Arc<Mutex<BackendStatusView>>,
) {
    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                for event in stream.poll_events() {
                    record_event(status, event);
                }
            }
        }
    }
}

fn update_status(status: &Arc<Mutex<BackendStatusView>>, state: &str, detail: String) {
    if let Ok(mut s) = status.lock() {
        s.state = state.to_owned();
        s.detail = detail;
    }
}

fn set_sr_mode(
    status: &Arc<Mutex<BackendStatusView>>,
    state: &str,
    detail: String,
    sr_mode: SrModeView,
) {
    if let Ok(mut s) = status.lock() {
        s.state = state.to_owned();
        s.detail = detail;
        s.sr_mode = sr_mode;
    }
}

fn record_event(status: &Arc<Mutex<BackendStatusView>>, event: BackendEvent) {
    if let Ok(mut s) = status.lock() {
        s.events.push(format!("{event:?}"));
        s.events.truncate(20);
    }
}
