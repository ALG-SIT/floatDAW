//! Keep a real sandboxed AU or VST3 editor visible through its lifecycle.
//!
//! Example:
//! `cargo run -p float-plugin-sandbox --example plugin_editor_probe -- --backend au --host target/debug/float-plugin-host --au-id 'aumu:NiK8:-NI-'`

use float_plugin_sandbox::{
    DEFAULT_SANDBOX_BLOCK_FRAMES, PluginHealth, SandboxGainChain, SandboxInputBus,
    SandboxNoteEvent, SandboxOutputBus,
};
use serde_json::{Value, json};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Debug)]
struct Args {
    backend: String,
    host: PathBuf,
    au_id: Option<String>,
    bundle: Option<PathBuf>,
    class_id: Option<String>,
    hold: Duration,
    note_duration_ms: u64,
    capture_state: Option<PathBuf>,
    capture_trigger: Option<PathBuf>,
    restore_state: Option<PathBuf>,
    play_note: bool,
}

fn usage() -> &'static str {
    "usage: plugin_editor_probe --backend au --host PATH --au-id TYPE:SUBTYPE:MANUFACTURER [--hold SECONDS] [--play-note] [--note-duration-ms MS] [--capture-state PATH] [--capture-trigger PATH] [--restore-state PATH]\n       plugin_editor_probe --backend vst3 --host PATH --bundle PATH [--class-id HEX32] [--hold SECONDS] [--play-note] [--note-duration-ms MS] [--capture-state PATH] [--capture-trigger PATH] [--restore-state PATH]"
}

fn parse_args() -> Result<Args, String> {
    let mut backend = None;
    let mut host = None;
    let mut au_id = None;
    let mut bundle = None;
    let mut class_id = None;
    let mut hold_seconds = 5_u64;
    let mut note_duration_ms = 2_000_u64;
    let mut capture_state = None;
    let mut capture_trigger = None;
    let mut restore_state = None;
    let mut play_note = false;
    let mut args = std::env::args().skip(1);
    while let Some(option) = args.next() {
        let value = || format!("missing value for {option}");
        match option.as_str() {
            "--backend" => backend = Some(args.next().ok_or_else(value)?),
            "--host" => host = Some(PathBuf::from(args.next().ok_or_else(value)?)),
            "--au-id" => au_id = Some(args.next().ok_or_else(value)?),
            "--bundle" => bundle = Some(PathBuf::from(args.next().ok_or_else(value)?)),
            "--class-id" => class_id = Some(args.next().ok_or_else(value)?),
            "--hold" => {
                hold_seconds = args
                    .next()
                    .ok_or_else(value)?
                    .parse()
                    .map_err(|_| "--hold must be an integer number of seconds".to_owned())?;
            }
            "--note-duration-ms" => {
                note_duration_ms = args
                    .next()
                    .ok_or_else(value)?
                    .parse()
                    .map_err(|_| "--note-duration-ms must be an integer".to_owned())?;
            }
            "--capture-state" => {
                capture_state = Some(PathBuf::from(args.next().ok_or_else(value)?))
            }
            "--capture-trigger" => {
                capture_trigger = Some(PathBuf::from(args.next().ok_or_else(value)?))
            }
            "--restore-state" => {
                restore_state = Some(PathBuf::from(args.next().ok_or_else(value)?))
            }
            "--play-note" => play_note = true,
            "--help" | "-h" => return Err(usage().to_owned()),
            _ => return Err(format!("unknown option {option}\n{}", usage())),
        }
    }
    let backend = backend.ok_or_else(|| usage().to_owned())?;
    if backend != "au" && backend != "vst3" {
        return Err("--backend must be au or vst3".to_owned());
    }
    if hold_seconds > 3600 {
        return Err("--hold must be at most 3600 seconds".to_owned());
    }
    validate_note_duration_ms(note_duration_ms)?;
    if (backend == "au") != au_id.is_some() || (backend == "vst3") != bundle.is_some() {
        return Err(usage().to_owned());
    }
    if backend == "au" && class_id.is_some() {
        return Err("--class-id is only valid with --backend vst3".to_owned());
    }
    validate_capture_args(capture_state.is_some(), capture_trigger.is_some())?;
    Ok(Args {
        backend,
        host: host.ok_or_else(|| "--host is required".to_owned())?,
        au_id,
        bundle,
        class_id,
        hold: Duration::from_secs(hold_seconds),
        note_duration_ms,
        capture_state,
        capture_trigger,
        restore_state,
        play_note,
    })
}

fn emit(event: &str, started: Instant, details: Value) {
    println!(
        "{}",
        json!({"event": event, "elapsed_ms": started.elapsed().as_millis(), "details": details})
    );
    let _ = io::stdout().flush();
}

fn hold_and_report(
    chain: &SandboxGainChain,
    label: &str,
    editor_expected_open: bool,
    started: Instant,
    hold: Duration,
    capture_state: Option<&PathBuf>,
    capture_trigger: Option<&PathBuf>,
) -> Result<bool, Box<dyn std::error::Error>> {
    let until = Instant::now() + hold;
    let mut capture_trigger_consumed = false;
    while Instant::now() < until {
        std::thread::sleep(
            Duration::from_millis(500).min(until.saturating_duration_since(Instant::now())),
        );
        if let (Some(state_path), Some(trigger_path)) = (capture_state, capture_trigger)
            && !capture_trigger_consumed
            && trigger_path.exists()
        {
            std::fs::remove_file(trigger_path)?;
            let state = chain.save_state()?;
            std::fs::write(state_path, &state)?;
            capture_trigger_consumed = true;
            emit(
                "state_captured",
                started,
                json!({"path": state_path, "bytes": state.len(), "trigger": trigger_path}),
            );
        }
        let status = chain.editor_status()?;
        let health = chain.poll_health();
        emit(
            "observe",
            started,
            json!({"phase": label, "editor": status, "health": format!("{health:?}")}),
        );
        if health != PluginHealth::Available {
            return Err(format!("plug-in health changed during {label} hold: {health:?}").into());
        }
        if editor_expected_open != status.is_some() {
            return Err(format!(
                "editor unexpectedly {} during {label} hold",
                if editor_expected_open {
                    "closed"
                } else {
                    "opened"
                }
            )
            .into());
        }
    }
    Ok(capture_trigger_consumed)
}

fn require_capture_trigger_consumed(
    trigger_path: Option<&Path>,
    consumed: bool,
) -> Result<(), &'static str> {
    if trigger_path.is_some() && !consumed {
        Err("capture_trigger_not_consumed")
    } else {
        Ok(())
    }
}

fn validate_capture_args(
    has_capture_state: bool,
    has_capture_trigger: bool,
) -> Result<(), &'static str> {
    if has_capture_trigger && !has_capture_state {
        Err("--capture-trigger requires --capture-state")
    } else {
        Ok(())
    }
}

fn validate_note_duration_ms(note_duration_ms: u64) -> Result<(), String> {
    if !(1..=30_000).contains(&note_duration_ms) {
        Err("--note-duration-ms must be between 1 and 30000".to_owned())
    } else {
        Ok(())
    }
}

#[derive(Debug, PartialEq)]
struct RenderedAudioMetrics {
    peak: f32,
    rms: f64,
    sample_count: usize,
}

#[derive(Debug, PartialEq)]
enum RenderedAudioError {
    NonFiniteSample,
    NonFiniteMetrics,
    Silent,
}

impl std::fmt::Display for RenderedAudioError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NonFiniteSample => formatter.write_str("MIDI note produced non-finite samples"),
            Self::NonFiniteMetrics => formatter.write_str("MIDI note produced non-finite metrics"),
            Self::Silent => formatter.write_str("MIDI note produced no measurable audio"),
        }
    }
}

impl std::error::Error for RenderedAudioError {}

fn analyze_rendered_audio(samples: &[f32]) -> Result<RenderedAudioMetrics, RenderedAudioError> {
    let mut peak = 0.0_f32;
    let mut square_sum = 0.0_f64;
    for &sample in samples {
        if !sample.is_finite() {
            return Err(RenderedAudioError::NonFiniteSample);
        }
        peak = peak.max(sample.abs());
        square_sum += f64::from(sample) * f64::from(sample);
    }
    let rms = (square_sum / samples.len().max(1) as f64).sqrt();
    if !peak.is_finite() || !square_sum.is_finite() || !rms.is_finite() {
        return Err(RenderedAudioError::NonFiniteMetrics);
    }
    if peak <= 1.0e-6 || rms <= 1.0e-8 {
        return Err(RenderedAudioError::Silent);
    }
    Ok(RenderedAudioMetrics {
        peak,
        rms,
        sample_count: samples.len(),
    })
}

fn note_blocks_for_duration_ms(note_duration_ms: u64) -> usize {
    const FRAMES_PER_MILLISECOND_AT_48_KHZ: u64 = 48;
    note_duration_ms
        .saturating_mul(FRAMES_PER_MILLISECOND_AT_48_KHZ)
        .div_ceil(DEFAULT_SANDBOX_BLOCK_FRAMES as u64)
        .max(1) as usize
}

fn render_midi_note(
    chain: &SandboxGainChain,
    started: Instant,
    note_duration_ms: u64,
) -> Result<(), Box<dyn std::error::Error>> {
    const FRAMES: usize = DEFAULT_SANDBOX_BLOCK_FRAMES;
    let note_blocks = note_blocks_for_duration_ms(note_duration_ms);
    let input_data: Vec<_> = chain
        .input_bus_descriptors()
        .iter()
        .filter(|bus| bus.active)
        .map(|bus| {
            (
                bus.index,
                bus.channels,
                vec![0.0_f32; FRAMES],
                if bus.channels == 2 {
                    vec![0.0_f32; FRAMES]
                } else {
                    Vec::new()
                },
            )
        })
        .collect();
    let inputs: Vec<_> = input_data
        .iter()
        .map(|(index, channels, left, right)| SandboxInputBus {
            index: *index,
            channels: *channels,
            left: Some(left),
            right: if *channels == 2 {
                Some(right.as_slice())
            } else {
                None
            },
        })
        .collect();
    let mut output_data: Vec<_> = chain
        .output_bus_descriptors()
        .iter()
        .filter(|bus| bus.active)
        .map(|bus| {
            (
                bus.index,
                bus.channels,
                vec![0.0_f32; FRAMES],
                if bus.channels == 2 {
                    vec![0.0_f32; FRAMES]
                } else {
                    Vec::new()
                },
            )
        })
        .collect();
    let mut rendered_samples = Vec::with_capacity(FRAMES * note_blocks * 4);
    let mut ready_blocks = 0_u64;
    for block_index in 0..note_blocks * 2 {
        if block_index == 0 {
            if !chain.push_note_event(SandboxNoteEvent {
                channel: 0,
                sample_offset: 0,
                key: 60,
                velocity: 100,
                note_on: true,
            }) {
                return Err("MIDI note-on queue is full".into());
            }
        } else if block_index == note_blocks
            && !chain.push_note_event(SandboxNoteEvent {
                channel: 0,
                sample_offset: 0,
                key: 60,
                velocity: 0,
                note_on: false,
            })
        {
            return Err("MIDI note-off queue is full".into());
        }
        let mut outputs: Vec<_> = output_data
            .iter_mut()
            .map(|(index, channels, left, right)| SandboxOutputBus {
                index: *index,
                channels: *channels,
                left,
                right,
            })
            .collect();
        let block = chain.process_buses_offline_block(FRAMES, &inputs, &mut outputs);
        ready_blocks += u64::from(block.ready);
        drop(outputs);
        for (_, channels, left, right) in &output_data {
            for frame in 0..FRAMES {
                for sample in [left[frame], if *channels == 2 { right[frame] } else { 0.0 }] {
                    rendered_samples.push(sample);
                }
            }
        }
        if chain.poll_health() != PluginHealth::Available {
            return Err("plug-in health changed during MIDI audio render".into());
        }
    }
    let metrics = analyze_rendered_audio(&rendered_samples)?;
    emit(
        "midi_audio",
        started,
        json!({"note": "C4", "velocity": 100, "note_duration_ms": note_duration_ms,
            "tail_duration_ms": note_duration_ms, "frames": FRAMES * note_blocks * 2,
            "peak": metrics.peak, "rms": metrics.rms, "sample_count": metrics.sample_count,
            "ready_blocks": ready_blocks, "underruns": chain.underrun_count(),
            "health": format!("{:?}", chain.poll_health())}),
    );
    Ok(())
}

fn run(args: Args) -> Result<(), Box<dyn std::error::Error>> {
    float_plugin_sandbox::initialize_plugin_host_app();
    let started = Instant::now();
    emit(
        "start",
        started,
        json!({"backend": args.backend, "host": args.host, "hold_seconds": args.hold.as_secs()}),
    );
    let chain = match args.backend.as_str() {
        "au" => {
            SandboxGainChain::spawn_au(&args.host, args.au_id.as_deref().expect("validated AU id"))?
        }
        "vst3" => SandboxGainChain::spawn_vst3(
            &args.host,
            args.bundle.as_deref().expect("validated VST3 bundle"),
            args.class_id.as_deref(),
        )?,
        _ => unreachable!("backend was validated"),
    };
    let health = chain.poll_health();
    emit(
        "spawned",
        started,
        json!({"health": format!("{health:?}"), "accepts_midi": chain.accepts_midi(),
            "inputs": chain.input_bus_descriptors(), "outputs": chain.output_bus_descriptors()}),
    );
    if health != PluginHealth::Available {
        return Err(format!("plug-in child is not available: {health:?}").into());
    }

    if let Some(path) = &args.restore_state {
        let bytes = std::fs::read(path)?;
        chain.load_state(&bytes)?;
        emit(
            "state_restored",
            started,
            json!({"path": path, "bytes": bytes.len()}),
        );
    }

    let open = chain.open_editor("Float DAW plug-in editor probe")?;
    emit(
        "opened",
        started,
        json!({"reported_size": {"width": open.0, "height": open.1}, "status": chain.editor_status()?}),
    );
    let trigger_consumed = hold_and_report(
        &chain,
        "open",
        true,
        started,
        args.hold,
        args.capture_state.as_ref(),
        args.capture_trigger.as_ref(),
    )?;
    if let Err(code) =
        require_capture_trigger_consumed(args.capture_trigger.as_deref(), trigger_consumed)
    {
        emit(
            "capture_failed",
            started,
            json!({"error": code, "trigger": args.capture_trigger}),
        );
        return Err(code.into());
    }

    if args.capture_trigger.is_none()
        && let Some(path) = &args.capture_state
    {
        let state = chain.save_state()?;
        std::fs::write(path, &state)?;
        emit(
            "state_captured",
            started,
            json!({"path": path, "bytes": state.len()}),
        );
    }
    if args.play_note {
        render_midi_note(&chain, started, args.note_duration_ms)?;
    }

    chain.close_editor()?;
    let closed_status = chain.editor_status()?;
    if closed_status.is_some() {
        return Err(format!("editor remained open after close: {closed_status:?}").into());
    }
    emit("closed", started, json!({"status": closed_status}));
    hold_and_report(&chain, "closed", false, started, args.hold, None, None)?;

    let reopen = chain.open_editor("Float DAW plug-in editor probe (reopened)")?;
    emit(
        "reopened",
        started,
        json!({"reported_size": {"width": reopen.0, "height": reopen.1}, "status": chain.editor_status()?}),
    );
    hold_and_report(&chain, "reopened", true, started, args.hold, None, None)?;

    let graceful = chain.shutdown_child_with_status();
    emit("shutdown", started, json!({"graceful": graceful}));
    if !graceful {
        return Err("plug-in child required forced termination during shutdown".into());
    }
    Ok(())
}

fn main() {
    match parse_args().and_then(|args| run(args).map_err(|error| error.to_string())) {
        Ok(()) => {}
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        RenderedAudioError, RenderedAudioMetrics, analyze_rendered_audio,
        note_blocks_for_duration_ms, require_capture_trigger_consumed, validate_capture_args,
        validate_note_duration_ms,
    };
    use std::path::Path;

    #[test]
    fn zero_hold_without_a_capture_fails_the_capture_postcondition() {
        assert_eq!(
            require_capture_trigger_consumed(Some(Path::new("capture.trigger")), false),
            Err("capture_trigger_not_consumed")
        );
    }

    #[test]
    fn consumed_capture_trigger_satisfies_the_postcondition() {
        assert_eq!(
            require_capture_trigger_consumed(Some(Path::new("capture.trigger")), true),
            Ok(())
        );
    }

    #[test]
    fn capture_without_a_trigger_does_not_require_trigger_consumption() {
        assert_eq!(require_capture_trigger_consumed(None, false), Ok(()));
    }

    #[test]
    fn state_only_capture_remains_valid() {
        assert_eq!(validate_capture_args(true, false), Ok(()));
    }

    #[test]
    fn trigger_requires_a_state_output_path() {
        assert_eq!(
            validate_capture_args(false, true),
            Err("--capture-trigger requires --capture-state")
        );
    }

    #[test]
    fn state_and_trigger_are_valid_together() {
        assert_eq!(validate_capture_args(true, true), Ok(()));
    }

    #[test]
    fn capture_args_can_both_be_absent() {
        assert_eq!(validate_capture_args(false, false), Ok(()));
    }

    #[test]
    fn note_duration_uses_sufficient_sustain_and_tail_blocks() {
        assert_eq!(note_blocks_for_duration_ms(1), 1);
        assert_eq!(note_blocks_for_duration_ms(64), 24);
        assert_eq!(note_blocks_for_duration_ms(2_000), 750);
    }

    #[test]
    fn note_duration_is_bounded_and_nonzero() {
        assert!(validate_note_duration_ms(1).is_ok());
        assert!(validate_note_duration_ms(30_000).is_ok());
        assert!(validate_note_duration_ms(0).is_err());
        assert!(validate_note_duration_ms(30_001).is_err());
    }

    #[test]
    fn rendered_audio_rejects_nan_and_both_infinities() {
        for sample in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(
                analyze_rendered_audio(&[sample]),
                Err(RenderedAudioError::NonFiniteSample)
            );
        }
    }

    #[test]
    fn rendered_audio_rejects_non_finite_sample_mixed_with_finite_audio() {
        assert_eq!(
            analyze_rendered_audio(&[0.25, -0.5, f32::NAN, 0.75]),
            Err(RenderedAudioError::NonFiniteSample)
        );
    }

    #[test]
    fn rendered_audio_accepts_finite_audible_samples() {
        assert_eq!(
            analyze_rendered_audio(&[0.25, -0.5, 0.75]),
            Ok(RenderedAudioMetrics {
                peak: 0.75,
                rms: (0.875_f64 / 3.0).sqrt(),
                sample_count: 3,
            })
        );
    }

    #[test]
    fn rendered_audio_rejects_silence_and_threshold_boundary() {
        assert_eq!(
            analyze_rendered_audio(&[0.0, 0.0]),
            Err(RenderedAudioError::Silent)
        );
        assert_eq!(
            analyze_rendered_audio(&[1.0e-6]),
            Err(RenderedAudioError::Silent)
        );
    }
}
