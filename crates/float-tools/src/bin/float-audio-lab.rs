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
use float_engine::{AudioBackendAdapter, NullBackend, StreamRequest};
use float_media::MediaImportService;
use serde::Serialize;
use uuid::Uuid;

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() {
    if let Err(error) = run() {
        eprintln!("float-audio-lab: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if matches!(command.as_str(), "--help" | "-h" | "help") {
        println!("{}", usage());
        return Ok(());
    }
    let options = Options::parse(args)?;
    match command.as_str() {
        "create" => create_project(&options),
        "import" => import_audio(&options),
        "run" => run_audio_test(&options),
        value => Err(format!("unknown command {value:?}\n{}", usage()).into()),
    }
}

fn usage() -> String {
    "usage:\n  float-audio-lab create --project PATH\n  float-audio-lab import --project PATH --audio WAV\n  float-audio-lab run --project PATH [--duration-ms 3000] [--block-size 128] \\\n+     [--plugin builtin:float.reverb] [--parameter room_size] [--from 0.1] [--to 0.9] \\\n+     [--steps 60] [--output-wav PATH] [--report-json PATH] [--fail-on-xrun]"
        .to_owned()
}

#[derive(Default)]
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
}

fn bad(error: impl std::fmt::Display) -> String {
    format!("invalid numeric option: {error}")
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
