//! Read-only waveform diagnostics for an existing Float DAW project.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use float_core::CommandBus;
use float_engine::EngineService;
use float_media::{PeakPyramid, load_playback_buffer, peaks_cache_path, resolve_media_ref};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let project_dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .ok_or("usage: diagnose_waveform_project <project-dir>")?;
    let rebuild_cache = std::env::args_os()
        .nth(2)
        .is_some_and(|arg| arg == "--rebuild-cache");
    diagnose(&project_dir, rebuild_cache)
}

fn diagnose(project_dir: &Path, rebuild_cache: bool) -> Result<(), Box<dyn std::error::Error>> {
    let outcome = float_persist::load_project(project_dir);
    println!(
        "project={} decision={:?}",
        project_dir.display(),
        outcome.decision()
    );
    let loaded = outcome.into_loaded().ok_or("project did not load")?;
    let project = loaded.project();
    let sample_rate = project.meta().sample_rate();
    let mut media = HashMap::new();

    for asset in project.pool() {
        let original = asset
            .original_ref()
            .map(|reference| resolve_media_ref(project_dir, reference));
        let proxy = resolve_media_ref(project_dir, asset.proxy_ref());
        let buffer = load_playback_buffer(project_dir, asset, 2, 1, sample_rate)?;
        let cache = peaks_cache_path(project_dir, asset.hash(), sample_rate);
        let cached = if rebuild_cache {
            Some(float_media::load_or_rebuild_peak_pyramid(&cache, &buffer)?)
        } else {
            PeakPyramid::load(&cache)
        };
        println!(
            "media_id={:?} original={} proxy={} buffer_frames={} channels={} sample_rate={}",
            asset.id(),
            original
                .as_ref()
                .map_or_else(|| "<none>".to_owned(), |path| path.display().to_string()),
            proxy.display(),
            buffer.frames(),
            buffer.channels(),
            buffer.sample_rate()
        );
        println!(
            "cache={} exists={} load={} cached_frames={} frames_match={} base_bin={} levels={:?}",
            cache.display(),
            cache.exists(),
            cached.is_some(),
            cached.as_ref().map_or(0, PeakPyramid::frames),
            cached
                .as_ref()
                .is_some_and(|pyramid| pyramid.frames() == buffer.frames() as u64),
            cached.as_ref().map_or(0, PeakPyramid::base_bin),
            cached
                .as_ref()
                .map_or_else(Vec::new, PeakPyramid::level_layout)
        );
        media.insert(asset.id(), buffer);
    }

    let service = EngineService::new_with_project_dir(
        CommandBus::with_revision(project.clone(), loaded.revision()),
        media,
        256,
        project_dir,
    )?;
    for track in project.tracks() {
        for clip in track.clips() {
            let float_core::ClipContent::Audio(audio) = &clip.content else {
                continue;
            };
            let start = audio.source_start.get().max(0) as u64;
            let end = start.saturating_add(audio.source_len as u64);
            let pyramid = service
                .peak_pyramid(audio.media_id)
                .ok_or("missing in-memory pyramid")?;
            println!(
                "clip={:?} media_id={:?} source=[{}, {}) requested_frames={} pyramid_frames={} base_bin={} levels={:?}",
                clip.id,
                audio.media_id,
                start,
                end,
                end - start,
                pyramid.frames(),
                pyramid.base_bin(),
                pyramid.level_layout()
            );
            for bins in [4, 512, 2048, 8192] {
                let can_serve = pyramid.can_serve(start, end, bins);
                let bytes = service
                    .query_peaks(audio.media_id, 0, start, end, bins)
                    .ok_or("query failed")?;
                let pairs: Vec<(f32, f32)> = bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|pair| {
                        (
                            f32::from_le_bytes(pair[0..4].try_into().unwrap()),
                            f32::from_le_bytes(pair[4..8].try_into().unwrap()),
                        )
                    })
                    .collect();
                let nonzero: Vec<usize> = pairs
                    .iter()
                    .enumerate()
                    .filter_map(|(index, &(min, max))| {
                        ((min != 0.0) || (max != 0.0)).then_some(index)
                    })
                    .collect();
                let distribution = nonzero.first().zip(nonzero.last()).map_or_else(
                    || "none".to_owned(),
                    |(first, last)| {
                        format!("{}..={} ({}/{})", first, last, nonzero.len(), pairs.len())
                    },
                );
                println!(
                    "query bins={} returned_bins={} nonzero={} can_serve={} path={}",
                    bins,
                    pairs.len(),
                    distribution,
                    can_serve,
                    if can_serve { "pyramid" } else { "raw" }
                );
            }
        }
    }
    Ok(())
}
