//! Headless real-time playback and effect-automation harness for Float DAW.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use float_core::{
    Actor, AddClip, AddMediaAsset, AddTrack, ApplyContext, AudioClipContent, Batch, ClipContent,
    ClipExtent, ClipId, ClipPlacement, Command, CommandPolicy, InsertEffect, InstanceId, MediaId,
    PermissionLevel, SampleTime, SetEffectParam, StretchMode, Timestamp, TrackId, TrackKind,
};
use float_dsp::{AnalysisKind, AnalysisSummary};
use float_engine::{AudioBackendAdapter, NullBackend, StreamRequest};
use float_media::MediaImportService;
use serde::Serialize;
use uuid::Uuid;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    if let Err(error) = run() {
        eprintln!("float-audio-lab: {error}");
        let code = error
            .downcast_ref::<CliError>()
            .map_or(1, |error| error.code);
        std::process::exit(code);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if matches!(command.as_str(), "--help" | "-h" | "help") {
        println!("{}", usage());
        return Ok(());
    }
    let options = Options::parse(args).map_err(CliError::usage)?;
    match command.as_str() {
        "create" => create_project(&options),
        "import" => import_audio(&options),
        "run" => run_audio_test(&options),
        "synth" => synth_wav(&options),
        "analyze" => analyze_wav(&options),
        "compare" => compare_wavs(&options),
        value => Err(format!("unknown command {value:?}\n{}", usage()).into()),
    }
}

fn usage() -> String {
    "usage:\n  float-audio-lab create --project PATH\n  float-audio-lab import --project PATH --audio WAV\n  float-audio-lab synth --out PATH [--freq 440] [--seconds 2] [--sample-rate 48000] \\\n+     [--amplitude 0.5] [--channels 1] [--kind sine|noise|silence]\n  float-audio-lab run --project PATH [--duration-ms 3000] [--block-size 128] \\\n+     [--plugin builtin:float.reverb] [--parameter room_size] [--from 0.1] [--to 0.9] \\\n+     [--steps 60] [--output-wav PATH] [--report-json PATH] [--fail-on-xrun]"
        .to_owned()
        + "\n  float-audio-lab analyze --wav PATH [--kind full|loudness|spectrum|diagnostics] [--report-json PATH] [--start-ms N] [--end-ms N]\n  float-audio-lab compare --wav PATH --reference PATH [--tolerance N] [--report-json PATH] [--allow-length-mismatch]"
}

#[derive(Debug)]
struct CliError {
    code: i32,
    message: String,
}

impl CliError {
    fn usage(message: String) -> Self {
        Self { code: 2, message }
    }
    fn compare(message: impl Into<String>) -> Self {
        Self {
            code: 3,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for CliError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message.fmt(formatter)
    }
}

impl std::error::Error for CliError {}

struct Options {
    project: Option<PathBuf>,
    audio: Option<PathBuf>,
    duration_ms: u64,
    block_size: u32,
    plugin: String,
    parameter: String,
    from: f64,
    to: f64,
    steps: usize,
    output_wav: Option<PathBuf>,
    report_json: Option<PathBuf>,
    fail_on_xrun: bool,
    out: Option<PathBuf>,
    freq: f32,
    seconds: f64,
    sample_rate: u32,
    amplitude: f32,
    channels: u16,
    wav: Option<PathBuf>,
    reference: Option<PathBuf>,
    kind: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
    tolerance: f32,
    allow_length_mismatch: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            project: None,
            audio: None,
            duration_ms: 0,
            block_size: 0,
            plugin: String::new(),
            parameter: String::new(),
            from: 0.0,
            to: 0.0,
            steps: 0,
            output_wav: None,
            report_json: None,
            fail_on_xrun: false,
            out: None,
            freq: 440.0,
            seconds: 2.0,
            sample_rate: 48_000,
            amplitude: 0.5,
            channels: 1,
            wav: None,
            reference: None,
            kind: "full".to_owned(),
            start_ms: None,
            end_ms: None,
            tolerance: 0.0,
            allow_length_mismatch: false,
        }
    }
}

impl Options {
    fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut result = Self {
            duration_ms: 3_000,
            block_size: 128,
            plugin: "builtin:float.reverb".to_owned(),
            parameter: "room_size".to_owned(),
            from: 0.1,
            to: 0.9,
            steps: 60,
            kind: "full".to_owned(),
            tolerance: 1e-4,
            ..Self::default()
        };
        let mut args = args;
        while let Some(arg) = args.next() {
            let value = |args: &mut dyn Iterator<Item = String>| {
                args.next().ok_or_else(|| format!("{arg} requires a value"))
            };
            match arg.as_str() {
                "--project" => result.project = Some(PathBuf::from(value(&mut args)?)),
                "--audio" => result.audio = Some(PathBuf::from(value(&mut args)?)),
                "--duration-ms" => result.duration_ms = value(&mut args)?.parse().map_err(bad)?,
                "--block-size" => result.block_size = value(&mut args)?.parse().map_err(bad)?,
                "--plugin" => result.plugin = value(&mut args)?,
                "--parameter" => result.parameter = value(&mut args)?,
                "--from" => result.from = value(&mut args)?.parse().map_err(bad)?,
                "--to" => result.to = value(&mut args)?.parse().map_err(bad)?,
                "--steps" => result.steps = value(&mut args)?.parse().map_err(bad)?,
                "--output-wav" => result.output_wav = Some(PathBuf::from(value(&mut args)?)),
                "--report-json" => result.report_json = Some(PathBuf::from(value(&mut args)?)),
                "--fail-on-xrun" => result.fail_on_xrun = true,
                "--out" => result.out = Some(PathBuf::from(value(&mut args)?)),
                "--freq" => result.freq = value(&mut args)?.parse().map_err(bad)?,
                "--seconds" => result.seconds = value(&mut args)?.parse().map_err(bad)?,
                "--sample-rate" => result.sample_rate = value(&mut args)?.parse().map_err(bad)?,
                "--amplitude" => result.amplitude = value(&mut args)?.parse().map_err(bad)?,
                "--channels" => result.channels = value(&mut args)?.parse().map_err(bad)?,
                "--kind" => result.kind = value(&mut args)?,
                "--wav" => result.wav = Some(PathBuf::from(value(&mut args)?)),
                "--reference" => result.reference = Some(PathBuf::from(value(&mut args)?)),
                "--start-ms" => result.start_ms = Some(value(&mut args)?.parse().map_err(bad)?),
                "--end-ms" => result.end_ms = Some(value(&mut args)?.parse().map_err(bad)?),
                "--tolerance" => result.tolerance = value(&mut args)?.parse().map_err(bad)?,
                "--allow-length-mismatch" => result.allow_length_mismatch = true,
                "--help" | "-h" => return Err(usage()),
                value => return Err(format!("unknown option {value:?}")),
            }
        }
        if result.block_size == 0 || result.duration_ms == 0 || result.steps == 0 {
            return Err("duration, block size, and steps must be non-zero".to_owned());
        }
        Ok(result)
    }

    fn project(&self) -> Result<&Path, String> {
        self.project
            .as_deref()
            .ok_or_else(|| "--project PATH is required".to_owned())
    }

    fn audio(&self) -> Result<&Path, String> {
        self.audio
            .as_deref()
            .ok_or_else(|| "--audio WAV is required".to_owned())
    }

    fn wav(&self) -> Result<&Path, String> {
        self.wav
            .as_deref()
            .ok_or_else(|| "--wav PATH is required".to_owned())
    }

    fn reference(&self) -> Result<&Path, String> {
        self.reference
            .as_deref()
            .ok_or_else(|| "--reference PATH is required".to_owned())
    }
}

fn parse_kind(value: &str) -> Result<AnalysisKind, String> {
    match value {
        "full" => Ok(AnalysisKind::Full),
        "loudness" => Ok(AnalysisKind::Loudness),
        "spectrum" => Ok(AnalysisKind::Spectrum),
        "diagnostics" => Ok(AnalysisKind::Diagnostics),
        _ => Err(format!("invalid analysis kind {value:?}")),
    }
}

fn bad(error: impl std::fmt::Display) -> String {
    format!("invalid numeric option: {error}")
}

struct WavData {
    sample_rate: u32,
    channels: u16,
    samples: Vec<f32>,
}

#[derive(Serialize)]
struct AnalyzeReport {
    path: String,
    sample_rate: u32,
    channels: u16,
    frames: usize,
    duration_ms: f64,
    peak: f32,
    rms: f64,
    dc_offset: Vec<f64>,
    non_finite: usize,
    max_adjacent_step: f32,
    discontinuities: usize,
    silent_frames: usize,
    leading_silence_ms: f64,
    trailing_silence_ms: f64,
    analysis: AnalysisSummary,
}

#[derive(Serialize)]
struct CompareReport {
    frames_compared: usize,
    length_mismatch_frames: usize,
    max_abs_diff: f32,
    max_abs_diff_frame: Option<usize>,
    rms_diff: f64,
    snr_db: Option<f64>,
    identical: bool,
    first_divergence_frame: Option<usize>,
    within_tolerance: bool,
}

fn read_wav(path: &Path) -> Result<WavData, Box<dyn std::error::Error>> {
    let mut reader = hound::WavReader::open(path)?;
    let spec = reader.spec();
    if spec.channels == 0
        || !matches!(
            spec.sample_format,
            hound::SampleFormat::Float | hound::SampleFormat::Int
        )
    {
        return Err("unsupported WAV format".into());
    }
    let samples = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().collect::<Result<Vec<_>, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 2_f32.powi(i32::from(spec.bits_per_sample).saturating_sub(1));
            reader
                .samples::<i32>()
                .map(|sample| sample.map(|value| value as f32 / scale))
                .collect::<Result<Vec<_>, _>>()?
        }
    };
    if samples.len() % usize::from(spec.channels) != 0 {
        return Err("WAV contains an incomplete frame".into());
    }
    Ok(WavData {
        sample_rate: spec.sample_rate,
        channels: spec.channels,
        samples,
    })
}

fn analyze_wav(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let path = options.wav()?;
    let wav = read_wav(path)?;
    let channels = usize::from(wav.channels);
    let total_frames = wav.samples.len() / channels;
    let start = options
        .start_ms
        .unwrap_or(0)
        .saturating_mul(u64::from(wav.sample_rate))
        / 1_000;
    let end = options.end_ms.map_or(total_frames as u64, |ms| {
        ms.saturating_mul(u64::from(wav.sample_rate)) / 1_000
    });
    if end < start {
        return Err(CliError::usage("--end-ms must not be before --start-ms".to_owned()).into());
    }
    let start = (start as usize).min(total_frames);
    let end = (end as usize).min(total_frames);
    let samples = &wav.samples[start * channels..end * channels];
    let report = make_analyze_report(
        path,
        wav.sample_rate,
        wav.channels,
        samples,
        parse_kind(&options.kind)?,
    );
    write_report(&report, options.report_json.as_deref())?;
    Ok(())
}

fn make_analyze_report(
    path: &Path,
    sample_rate: u32,
    channels: u16,
    samples: &[f32],
    kind: AnalysisKind,
) -> AnalyzeReport {
    let channel_count = usize::from(channels);
    let frames = samples.len() / channel_count;
    let finite = samples.iter().filter(|sample| sample.is_finite()).count();
    let peak = samples
        .iter()
        .filter(|sample| sample.is_finite())
        .map(|sample| sample.abs())
        .fold(0.0, f32::max);
    let rms = (samples
        .iter()
        .filter(|sample| sample.is_finite())
        .map(|sample| f64::from(*sample).powi(2))
        .sum::<f64>()
        / samples.len().max(1) as f64)
        .sqrt();
    let mut dc_offset = vec![0.0; channel_count];
    for frame in samples.chunks_exact(channel_count) {
        for (channel, sample) in frame.iter().enumerate() {
            if sample.is_finite() {
                dc_offset[channel] += f64::from(*sample);
            }
        }
    }
    for offset in &mut dc_offset {
        *offset /= frames.max(1) as f64;
    }
    let (max_adjacent_step, discontinuities) = channel_adjacent_metrics(samples, channel_count);
    let silent = |frame: &[f32]| {
        frame
            .iter()
            .all(|sample| sample.is_finite() && sample.abs() <= 0.001)
    };
    let silent_frames = samples
        .chunks_exact(channel_count)
        .filter(|frame| silent(frame))
        .count();
    let leading = samples
        .chunks_exact(channel_count)
        .take_while(|frame| silent(frame))
        .count();
    let trailing = samples
        .chunks_exact(channel_count)
        .rev()
        .take_while(|frame| silent(frame))
        .count();
    AnalyzeReport {
        path: path.display().to_string(),
        sample_rate,
        channels,
        frames,
        duration_ms: frames as f64 * 1_000.0 / f64::from(sample_rate),
        peak,
        rms,
        dc_offset,
        non_finite: samples.len() - finite,
        max_adjacent_step,
        discontinuities,
        silent_frames,
        leading_silence_ms: leading as f64 * 1_000.0 / f64::from(sample_rate),
        trailing_silence_ms: trailing as f64 * 1_000.0 / f64::from(sample_rate),
        analysis: float_dsp::analyze_interleaved(samples, channels, sample_rate, kind),
    }
}

fn channel_adjacent_metrics(samples: &[f32], channels: usize) -> (f32, usize) {
    if channels == 0 {
        return (0.0, 0);
    }
    let mut max_step = 0.0_f32;
    let mut discontinuities = 0;
    for channel in 0..channels {
        let values = samples.iter().skip(channel).step_by(channels);
        let mut previous: Option<f32> = None;
        for value in values {
            if let Some(prior) = previous
                && prior.is_finite()
                && value.is_finite()
            {
                let delta = (*value - prior).abs();
                max_step = max_step.max(delta);
                if delta > 0.5 {
                    discontinuities += 1;
                }
            }
            previous = Some(*value);
        }
    }
    (max_step, discontinuities)
}

fn compare_wavs(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let wav = read_wav(options.wav()?)?;
    let reference = read_wav(options.reference()?)?;
    if wav.sample_rate != reference.sample_rate || wav.channels != reference.channels {
        let error = serde_json::json!({"error":"format_mismatch","wav_sample_rate":wav.sample_rate,"reference_sample_rate":reference.sample_rate,"wav_channels":wav.channels,"reference_channels":reference.channels});
        println!("{}", serde_json::to_string(&error)?);
        return Err("WAV sample rate or channels differ".into());
    }
    let channels = usize::from(wav.channels);
    let wav_frames = wav.samples.len() / channels;
    let reference_frames = reference.samples.len() / channels;
    if wav_frames != reference_frames && !options.allow_length_mismatch {
        let error = serde_json::json!({"error":"length_mismatch","wav_frames":wav_frames,"reference_frames":reference_frames});
        println!("{}", serde_json::to_string(&error)?);
        return Err("WAV lengths differ (use --allow-length-mismatch)".into());
    }
    let frames = wav_frames.min(reference_frames);
    let mut max_abs_diff = 0.0_f32;
    let mut max_frame = None;
    let mut sum_diff = 0.0_f64;
    let mut sum_reference = 0.0_f64;
    let mut first = None;
    for frame in 0..frames {
        let mut frame_max = 0.0_f32;
        for channel in 0..channels {
            let a = wav.samples[frame * channels + channel];
            let b = reference.samples[frame * channels + channel];
            let diff = (a - b).abs();
            frame_max = frame_max.max(diff);
            sum_diff += f64::from(diff).powi(2);
            sum_reference += f64::from(b).powi(2);
        }
        if frame_max > max_abs_diff {
            max_abs_diff = frame_max;
            max_frame = Some(frame);
        }
        if first.is_none() && frame_max > options.tolerance {
            first = Some(frame);
        }
    }
    let identical = max_abs_diff == 0.0 && wav_frames == reference_frames;
    let report = CompareReport {
        frames_compared: frames,
        length_mismatch_frames: wav_frames.abs_diff(reference_frames),
        max_abs_diff,
        max_abs_diff_frame: max_frame,
        rms_diff: (sum_diff / (frames * channels).max(1) as f64).sqrt(),
        snr_db: if identical {
            None
        } else if sum_diff == 0.0 {
            Some(f64::INFINITY)
        } else {
            Some(10.0 * (sum_reference / sum_diff).log10())
        },
        identical,
        first_divergence_frame: first,
        within_tolerance: first.is_none() && wav_frames == reference_frames,
    };
    write_report(&report, options.report_json.as_deref())?;
    if !report.within_tolerance {
        return Err(CliError::compare("audio differs beyond tolerance").into());
    }
    Ok(())
}

fn write_report<T: Serialize>(
    report: &T,
    path: Option<&Path>,
) -> Result<(), Box<dyn std::error::Error>> {
    let compact = serde_json::to_string(report)?;
    println!("{compact}");
    if let Some(path) = path {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, format!("{}\n", serde_json::to_string_pretty(report)?))?;
    }
    Ok(())
}

fn synth_wav(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let path = options
        .out
        .as_deref()
        .ok_or_else(|| "--out PATH is required".to_owned())?;
    if options.sample_rate == 0
        || options.channels == 0
        || !options.seconds.is_finite()
        || options.seconds <= 0.0
        || !options.freq.is_finite()
        || !options.amplitude.is_finite()
    {
        return Err("sample rate, channels, seconds, frequency, and amplitude must be valid and positive where applicable".into());
    }
    let frames = (f64::from(options.sample_rate) * options.seconds).round() as usize;
    if frames == 0 {
        return Err("seconds is too short to produce a frame".into());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: options.channels,
            sample_rate: options.sample_rate,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?;
    let mut state = 0x1234_5678_u32;
    for frame in 0..frames {
        let phase =
            std::f32::consts::TAU * options.freq * frame as f32 / options.sample_rate as f32;
        let value = match options.kind.as_str() {
            "sine" | "full" => phase.sin() * options.amplitude,
            "silence" => 0.0,
            "noise" => {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * options.amplitude
            }
            kind => return Err(format!("invalid synth kind {kind:?}").into()),
        };
        let sample = (value.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        for _ in 0..options.channels {
            writer.write_sample(sample)?;
        }
    }
    writer.finalize()?;
    println!(
        "{{\"path\":{},\"sample_rate\":{},\"channels\":{},\"frames\":{frames}}}",
        json_path(path)?,
        options.sample_rate,
        options.channels
    );
    Ok(())
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 256),
    )
}

fn create_project(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let project = options.project()?;
    let (service, rt, decision) = float_tools::open_project_service(project, APP_VERSION)?;
    drop(rt);
    let service = Arc::try_unwrap(service).map_err(|_| "project service still has owners")?;
    service.shutdown()?;
    let decision = match decision {
        float_tools::ProjectOpenDecision::Created => "created",
        float_tools::ProjectOpenDecision::LoadedCurrent => "loaded_current",
        float_tools::ProjectOpenDecision::LoadedBackup => "loaded_backup",
        float_tools::ProjectOpenDecision::LoadedCurrentInitialized => "loaded_current_initialized",
    };
    println!(
        "{{\"project\":{},\"decision\":\"{decision}\"}}",
        json_path(project)?
    );
    Ok(())
}

fn import_audio(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let project_dir = options.project()?;
    let source = options.audio()?;
    let (service, rt, _) = float_tools::open_project_service(project_dir, APP_VERSION)?;
    let snapshot = service.snapshot()?;
    let sample_rate = snapshot.project().meta().sample_rate();
    let media_id = MediaId::from_uuid(Uuid::new_v4());
    let imported =
        MediaImportService::new(project_dir, sample_rate).import_wav(source, media_id)?;
    let frames = i64::try_from(imported.buffer().frames())?;
    let track = TrackId::from_uuid(Uuid::new_v4());
    let clip = ClipId::from_uuid(Uuid::new_v4());
    let name = source
        .file_stem()
        .and_then(|name| name.to_str())
        .unwrap_or("Imported audio")
        .to_owned();
    service.apply_imported_media(
        imported.clone(),
        Batch::new(
            format!("Import {name}"),
            vec![
                Command::AddMediaAsset(AddMediaAsset {
                    asset: imported.asset().clone(),
                }),
                Command::AddTrack(AddTrack {
                    id: track,
                    kind: TrackKind::Audio,
                    name,
                }),
                Command::AddClip(AddClip {
                    track,
                    clip,
                    placement: ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    extent: ClipExtent::Samples { len: frames },
                    content: ClipContent::Audio(AudioClipContent::new(
                        media_id,
                        SampleTime::ZERO,
                        frames,
                        StretchMode::None,
                    )?),
                }),
            ],
        ),
        context(1),
    )?;
    service.save_project(project_dir, APP_VERSION)?;
    drop(rt);
    let service = Arc::try_unwrap(service).map_err(|_| "project service still has owners")?;
    service.shutdown()?;
    println!(
        "{{\"project\":{},\"track_id\":\"{}\",\"media_id\":\"{}\",\"frames\":{frames}}}",
        json_path(project_dir)?,
        track.as_uuid(),
        media_id.as_uuid()
    );
    Ok(())
}

#[derive(Serialize)]
struct AudioTestReport {
    sample_rate: u32,
    block_size: u32,
    duration_ms: u64,
    callbacks: usize,
    commands: usize,
    callback_budget_ns: u64,
    callback_p50_ns: u64,
    callback_p99_ns: u64,
    callback_max_ns: u64,
    callback_deadline_misses: usize,
    command_p50_ns: u64,
    command_p99_ns: u64,
    command_max_ns: u64,
    output_peak: f32,
    output_rms: f64,
    largest_adjacent_delta: f32,
    discontinuities_over_0_75: usize,
    non_finite_samples: usize,
    graph_swaps: u64,
    graphs_retired: u64,
}

struct PlaybackResult {
    samples: Vec<f32>,
    callback_ns: Vec<u64>,
}

fn run_audio_test(options: &Options) -> Result<(), Box<dyn std::error::Error>> {
    let project_dir = options.project()?;
    let (service, rt, _) = float_tools::open_project_service(project_dir, APP_VERSION)?;
    let snapshot = service.snapshot()?;
    let project = snapshot.project();
    let sample_rate = project.meta().sample_rate();
    let track = project
        .tracks()
        .iter()
        .find(|track| matches!(track.kind(), TrackKind::Audio | TrackKind::Midi))
        .ok_or("project has no playable track; run the import command first")?;
    let track_id = track.id();
    let instance = track
        .chain()
        .iter()
        .find(|effect| {
            format!(
                "{}:{}",
                backend_name(effect.plugin_id().backend),
                effect.plugin_id().id
            ) == options.plugin
        })
        .map_or_else(
            || InstanceId::from_uuid(Uuid::new_v4()),
            |effect| effect.id(),
        );
    if !track.chain().iter().any(|effect| effect.id() == instance) {
        service.apply_batch(
            Batch::new(
                "Audio lab insert effect",
                vec![Command::InsertEffect(InsertEffect {
                    track: track_id,
                    instance,
                    plugin_id: options.plugin.clone(),
                    at: track.chain().len(),
                })],
            ),
            context(2),
        )?;
    }

    let frames = (sample_rate as u64)
        .saturating_mul(options.duration_ms)
        .div_ceil(1_000);
    let callback_count = frames.div_ceil(u64::from(options.block_size)) as usize;
    let barrier = Arc::new(Barrier::new(2));
    let audio_barrier = Arc::clone(&barrier);
    let block_size = options.block_size;
    let audio = std::thread::Builder::new()
        .name("float-audio-lab-rt".to_owned())
        .spawn(
            move || -> Result<PlaybackResult, float_engine::AudioError> {
                let mut stream = NullBackend::new().open_output(
                    StreamRequest::stereo(sample_rate, block_size),
                    rt.into_callback(),
                )?;
                let mut samples = Vec::with_capacity(callback_count * block_size as usize * 2);
                let mut callback_ns = Vec::with_capacity(callback_count);
                let mut block = vec![0.0_f32; block_size as usize * 2];
                let budget =
                    Duration::from_secs_f64(f64::from(block_size) / f64::from(sample_rate));
                audio_barrier.wait();
                let mut deadline = Instant::now();
                for _ in 0..callback_count {
                    let started = Instant::now();
                    stream.process_block(&mut block)?;
                    callback_ns.push(started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
                    samples.extend_from_slice(&block);
                    deadline += budget;
                    let now = Instant::now();
                    if now < deadline {
                        std::thread::sleep(deadline - now);
                    }
                }
                Ok(PlaybackResult {
                    samples,
                    callback_ns,
                })
            },
        )?;

    service.transport().seek(0);
    service.transport().play();
    barrier.wait();
    let test_start = Instant::now();
    let mut command_ns = Vec::with_capacity(options.steps);
    for step in 0..options.steps {
        let scheduled = Duration::from_millis(
            options.duration_ms.saturating_mul((step + 1) as u64) / (options.steps + 1) as u64,
        );
        let now = test_start.elapsed();
        if now < scheduled {
            std::thread::sleep(scheduled - now);
        }
        let amount = if options.steps == 1 {
            1.0
        } else {
            step as f64 / (options.steps - 1) as f64
        };
        let value = options.from + (options.to - options.from) * amount;
        let started = Instant::now();
        service.apply_batch(
            Batch::new(
                "Audio lab parameter automation",
                vec![Command::SetEffectParam(SetEffectParam {
                    instance,
                    param_id: options.parameter.clone(),
                    value,
                })],
            ),
            context(3 + step as i64),
        )?;
        command_ns.push(started.elapsed().as_nanos().min(u128::from(u64::MAX)) as u64);
    }
    let playback = audio.join().map_err(|_| "audio lab thread panicked")??;
    service.transport().stop();
    service.save_project(project_dir, APP_VERSION)?;
    let service = Arc::try_unwrap(service).map_err(|_| "project service still has owners")?;
    let runtime = service.shutdown()?;

    if let Some(path) = &options.output_wav {
        write_wav(path, sample_rate, &playback.samples)?;
    }
    let budget_ns =
        u64::from(options.block_size).saturating_mul(1_000_000_000) / u64::from(sample_rate);
    let non_finite_samples = playback
        .samples
        .iter()
        .filter(|sample| !sample.is_finite())
        .count();
    let peak = playback.samples.iter().fold(0.0_f32, |peak, sample| {
        if sample.is_finite() {
            peak.max(sample.abs())
        } else {
            peak
        }
    });
    let rms = (playback
        .samples
        .iter()
        .filter(|sample| sample.is_finite())
        .map(|sample| f64::from(*sample) * f64::from(*sample))
        .sum::<f64>()
        / playback.samples.len().max(1) as f64)
        .sqrt();
    let deltas = playback
        .samples
        .as_chunks::<2>()
        .0
        .windows(2)
        .flat_map(|frames| {
            [
                (frames[1][0] - frames[0][0]).abs(),
                (frames[1][1] - frames[0][1]).abs(),
            ]
        })
        .collect::<Vec<_>>();
    let report = AudioTestReport {
        sample_rate,
        block_size: options.block_size,
        duration_ms: options.duration_ms,
        callbacks: playback.callback_ns.len(),
        commands: command_ns.len(),
        callback_budget_ns: budget_ns,
        callback_p50_ns: percentile(&playback.callback_ns, 50),
        callback_p99_ns: percentile(&playback.callback_ns, 99),
        callback_max_ns: playback.callback_ns.iter().copied().max().unwrap_or(0),
        callback_deadline_misses: playback
            .callback_ns
            .iter()
            .filter(|elapsed| **elapsed > budget_ns)
            .count(),
        command_p50_ns: percentile(&command_ns, 50),
        command_p99_ns: percentile(&command_ns, 99),
        command_max_ns: command_ns.iter().copied().max().unwrap_or(0),
        output_peak: peak,
        output_rms: rms,
        largest_adjacent_delta: deltas.iter().copied().fold(0.0_f32, f32::max),
        discontinuities_over_0_75: deltas.iter().filter(|delta| **delta > 0.75).count(),
        non_finite_samples,
        graph_swaps: runtime.graph_swaps,
        graphs_retired: runtime.graphs_retired,
    };
    let json = serde_json::to_string_pretty(&report)?;
    if let Some(path) = &options.report_json {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, format!("{json}\n"))?;
    }
    println!("{json}");
    if report.non_finite_samples > 0
        || (options.fail_on_xrun && report.callback_deadline_misses > 0)
    {
        return Err("audio health gate failed".into());
    }
    Ok(())
}

fn percentile(values: &[u64], percentile: usize) -> u64 {
    if values.is_empty() {
        return 0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_unstable();
    sorted[(sorted.len() - 1).saturating_mul(percentile) / 100]
}

fn backend_name(backend: float_core::PluginBackendKind) -> &'static str {
    match backend {
        float_core::PluginBackendKind::BuiltIn => "builtin",
        float_core::PluginBackendKind::Clap => "clap",
        float_core::PluginBackendKind::Vst3 => "vst3",
        float_core::PluginBackendKind::Au => "au",
    }
}

fn write_wav(path: &Path, sample_rate: u32, samples: &[f32]) -> Result<(), hound::Error> {
    let mut writer = hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 2,
            sample_rate,
            bits_per_sample: 32,
            sample_format: hound::SampleFormat::Float,
        },
    )?;
    for sample in samples {
        writer.write_sample(*sample)?;
    }
    writer.finalize()
}

fn json_path(path: &Path) -> Result<String, serde_json::Error> {
    serde_json::to_string(&path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::channel_adjacent_metrics;

    #[test]
    fn adjacent_metrics_skip_interleaved_channel_boundaries() {
        // Each channel is constant. The interleaved sequence changes by 2
        // between L/R, but there is no temporal change within either channel.
        assert_eq!(
            channel_adjacent_metrics(&[1.0, -1.0, 1.0, -1.0], 2),
            (0.0, 0)
        );
    }

    #[test]
    fn adjacent_metrics_count_each_channel_over_time() {
        assert_eq!(
            channel_adjacent_metrics(&[0.0, 0.0, 0.75, 0.0, 0.0, 0.0], 2),
            (0.75, 2)
        );
    }
}
