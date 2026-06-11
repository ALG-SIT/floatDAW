//! Manual Phase 0 WAV import, CommandBus edit, CPAL playback, and save example.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use float_core::{
    Actor, AddClip, AddTrack, ApplyContext, AudioClipContent, Batch, ClipContent, ClipExtent,
    ClipId, ClipPlacement, Command, CommandBus, CommandPolicy, MediaId, MixerState,
    PermissionLevel, Project, ProjectId, ProjectMeta, SampleTime, StretchMode, TimeSignature,
    Timestamp, TrackId, TrackKind,
};
use float_engine::{
    AudioBackendAdapter, AudioOutputStream, CpalBackend, EngineService, StreamRequest,
    SupportedBufferSize,
};
use float_media::MediaImportService;
use uuid::Uuid;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let wav_path = args.next().map(PathBuf::from).ok_or(
        "usage: cargo run -p float-engine --example play_timeline -- <wav path> [project dir]",
    )?;
    let project_dir = args
        .next()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("play_timeline.floatproj"));

    let mut backend = CpalBackend::new();
    let capabilities = backend.query_capabilities(None)?;
    let sample_rate = capabilities
        .default_sample_rate
        .ok_or("default output sample rate is unavailable")?;
    let block_size = choose_block_size(&capabilities.buffer_sizes);
    let project = empty_project(sample_rate)?;
    let mut service = EngineService::new(CommandBus::new(project), HashMap::new(), 256)?;
    let media_id = MediaId::from_uuid(Uuid::from_u128(2));
    let imported = service.import_wav(
        &MediaImportService::new(&project_dir, sample_rate),
        &wav_path,
        media_id,
        context(1),
    )?;
    let track_id = TrackId::from_uuid(Uuid::from_u128(3));
    let clip_frames = imported.buffer().frames();
    service.apply_batch(
        Batch::new(
            "Create imported timeline clip",
            vec![
                Command::AddTrack(AddTrack {
                    id: track_id,
                    kind: TrackKind::Audio,
                    name: wav_path
                        .file_stem()
                        .and_then(|name| name.to_str())
                        .unwrap_or("Imported WAV")
                        .to_owned(),
                }),
                Command::AddClip(AddClip {
                    track: track_id,
                    clip: ClipId::from_uuid(Uuid::from_u128(4)),
                    placement: ClipPlacement::Absolute {
                        start: SampleTime::ZERO,
                    },
                    extent: ClipExtent::samples(clip_frames as i64)?,
                    content: ClipContent::Audio(AudioClipContent::new(
                        media_id,
                        SampleTime::ZERO,
                        clip_frames as i64,
                        StretchMode::None,
                    )?),
                }),
            ],
        ),
        context(2),
    )?;
    service.save_project(&project_dir, env!("CARGO_PKG_VERSION"))?;

    let rt = service
        .take_rt_processor()
        .ok_or("RT processor was already detached")?;
    let mut request = StreamRequest::stereo(sample_rate, block_size);
    request.device_id = Some(capabilities.device.id.clone());
    request.max_callback_frames = 8192;
    let stream = backend.open_output(request, rt.into_callback())?;
    let transport = service.transport();
    transport.seek(0);
    transport.play();
    stream.start()?;
    thread::sleep(Duration::from_secs_f64(
        clip_frames as f64 / sample_rate as f64 + 0.1,
    ));
    transport.stop();
    stream.stop()?;
    drop(stream);
    let metrics = service.shutdown()?;

    println!(
        "played={} frames sample_rate={} device=\"{}\" project={} graph_swaps={} retired={}",
        clip_frames,
        sample_rate,
        capabilities.device.name,
        project_dir.display(),
        metrics.graph_swaps,
        metrics.graphs_retired
    );
    Ok(())
}

fn empty_project(sample_rate: u32) -> Result<Project, Box<dyn std::error::Error>> {
    let tempo_map = float_core::TempoMap::constant(sample_rate, 120.0)?;
    Ok(Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(1)),
            sample_rate,
            tempo_map,
            TimeSignature::new(4, 4)?,
        )?,
        Vec::new(),
        MixerState::default(),
        Vec::new(),
    )?)
}

fn context(timestamp: i64) -> ApplyContext {
    ApplyContext::execute(
        Actor::User,
        Timestamp::new(timestamp),
        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
    )
}

fn choose_block_size(sizes: &[SupportedBufferSize]) -> u32 {
    sizes
        .iter()
        .find_map(|size| match *size {
            SupportedBufferSize::Range { min, max } => Some(256_u32.clamp(min, max)),
            SupportedBufferSize::Unknown => None,
        })
        .unwrap_or(256)
}
