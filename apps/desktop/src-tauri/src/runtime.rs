use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use float_engine::{
    AudioBackendAdapter, AudioOutputStream, BackendEvent, CpalBackend, RtProcessor, StreamRequest,
};

use crate::facade::BackendStatusView;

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
    sample_rate: u32,
    receiver: mpsc::Receiver<()>,
    status: Arc<Mutex<BackendStatusView>>,
) {
    let mut backend = CpalBackend::new();
    let mut stream =
        match backend.open_output(StreamRequest::stereo(sample_rate, 256), rt.into_callback()) {
            Ok(stream) => stream,
            Err(error) => {
                update_status(
                    &status,
                    "transport_only",
                    format!("Audio output unavailable: {error}"),
                );
                return;
            }
        };
    if let Err(error) = stream.start() {
        update_status(
            &status,
            "transport_only",
            format!("Audio output could not start: {error}"),
        );
        return;
    }
    update_status(&status, "running", "Default audio output active".to_owned());

    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                for event in stream.poll_events() {
                    record_event(&status, event);
                }
            }
        }
    }
    let _ = stream.stop();
}

fn update_status(status: &Arc<Mutex<BackendStatusView>>, state: &str, detail: String) {
    if let Ok(mut status) = status.lock() {
        status.state = state.to_owned();
        status.detail = detail;
    }
}

fn record_event(status: &Arc<Mutex<BackendStatusView>>, event: BackendEvent) {
    if let Ok(mut status) = status.lock() {
        status.events.push(format!("{event:?}"));
        status.events.truncate(20);
    }
}
