//! Snapshot / query_state performance baseline (Codex F3 / integration task §8).
//!
//! Measures the cost of the atomic `query_state`-equivalent pipeline
//! (one `EngineSnapshot` -> overview + all track details + history -> JSON) at
//! 0 / 8 / 64 tracks and a heavy 64-track project with clips, so a regression in
//! snapshot generation or serialization is visible. Writes `performance.json`
//! to FLOAT_PERF_OUT (or target/) for the artifacts bundle.
//!
//! RT-safety note: `service.snapshot()` structurally clones Arc-shared project
//! state on the Service thread; it does not touch the audio RT callback path or
//! hold any realtime lock. This test asserts the whole build+serialize stays far
//! below a frame budget so it can never stall the UI thread meaningfully.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use float_core::{
    AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipPlacement, CommandBus, Db,
    MediaAsset, MediaId, MediaStorageMode, MixerState, PermissionLevel, Project, ProjectId,
    ProjectMeta, SampleTime, StretchMode, Track, TrackId, TrackKind, TrackMixState,
};
use float_engine::{EngineService, EngineServiceThread};
use float_media::MediaBuffer;
use float_tools::ToolApi;
use uuid::Uuid;

fn id(v: u128) -> Uuid {
    Uuid::from_u128(v)
}

fn heavy_track(index: u128, clips_per_track: usize) -> Track {
    let media = MediaId::from_uuid(id(500_000 + index));
    let clips: Vec<Clip> = (0..clips_per_track)
        .map(|c| {
            Clip::new(
                float_core::ClipId::from_uuid(id(600_000 + index * 100 + c as u128)),
                ClipPlacement::Absolute {
                    start: SampleTime::new((c as i64) * 4_096).unwrap(),
                },
                ClipExtent::samples(4_096).unwrap(),
                ClipContent::Audio(
                    AudioClipContent::new(media, SampleTime::ZERO, 4_096, StretchMode::None)
                        .unwrap(),
                ),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap()
        })
        .collect();
    Track::with_clips(
        TrackId::from_uuid(id(400_000 + index)),
        TrackKind::Audio,
        format!("track {index}"),
        clips,
        TrackMixState::default(),
    )
}

fn project_with(tracks: usize, clips_per_track: usize) -> Project {
    let sample_rate = 48_000;
    let track_vec: Vec<Track> = (0..tracks as u128)
        .map(|i| heavy_track(i, clips_per_track))
        .collect();
    // Each heavy track references media id 500_000+index; register those assets
    // so Project validation passes (only when there are clips).
    let media: Vec<MediaAsset> = if clips_per_track > 0 {
        (0..tracks as u128)
            .map(|i| {
                MediaAsset::new(
                    MediaId::from_uuid(id(500_000 + i)),
                    None,
                    format!("media/proxy/{i}.wav"),
                    format!("hash-{i}"),
                    MediaStorageMode::CopiedOriginal,
                )
            })
            .collect()
    } else {
        Vec::new()
    };
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(id(1)),
            sample_rate,
            float_core::TempoMap::constant(sample_rate, 120.0).unwrap(),
            float_core::TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        track_vec,
        MixerState::default(),
        media,
    )
    .unwrap()
}

struct Measured {
    label: String,
    tracks: usize,
    clips_per_track: usize,
    snapshot_us_median: f64,
    build_views_us_median: f64,
    serialize_us_median: f64,
    total_us_median: f64,
    payload_bytes: usize,
}

fn measure(label: &str, tracks: usize, clips_per_track: usize) -> Measured {
    let project = project_with(tracks, clips_per_track);
    // Provide a small shared media buffer for every referenced asset so the
    // engine graph compiles (only needed when tracks carry clips).
    let mut media_map = HashMap::new();
    if clips_per_track > 0 {
        let samples: Arc<[f32]> = Arc::from(vec![0.0f32; 4_096].into_boxed_slice());
        for i in 0..tracks as u128 {
            media_map.insert(
                MediaId::from_uuid(id(500_000 + i)),
                MediaBuffer::new(Arc::clone(&samples), 1, 48_000).unwrap(),
            );
        }
    }
    let service = EngineService::new(CommandBus::new(project), media_map, 32).unwrap();
    let (service, rt) = EngineServiceThread::spawn(service).unwrap();
    drop(rt);
    let service = Arc::new(service);
    let _api = ToolApi::new(
        Arc::clone(&service),
        "perf",
        PermissionLevel::ExecuteSafe,
        None,
    );

    let iters = 30;
    let mut snap = Vec::with_capacity(iters);
    let mut build = Vec::with_capacity(iters);
    let mut ser = Vec::with_capacity(iters);
    let mut total = Vec::with_capacity(iters);
    let mut payload = 0usize;

    for _ in 0..iters {
        let t0 = Instant::now();
        let snapshot = service.snapshot().unwrap();
        let t1 = Instant::now();
        let overview = ToolApi::overview_from(&snapshot);
        let details: Vec<_> = overview
            .tracks
            .iter()
            .map(|t| ToolApi::track_detail_from(&snapshot, t.track_id).unwrap())
            .collect();
        let history = ToolApi::history_from(&snapshot, 100);
        let t2 = Instant::now();
        let json = serde_json::to_string(&(&overview, &details, &history)).unwrap();
        let t3 = Instant::now();
        payload = json.len();
        snap.push((t1 - t0).as_secs_f64() * 1e6);
        build.push((t2 - t1).as_secs_f64() * 1e6);
        ser.push((t3 - t2).as_secs_f64() * 1e6);
        total.push((t3 - t0).as_secs_f64() * 1e6);
    }
    let median = |v: &mut Vec<f64>| {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        v[v.len() / 2]
    };
    drop(service);
    Measured {
        label: label.to_owned(),
        tracks,
        clips_per_track,
        snapshot_us_median: median(&mut snap),
        build_views_us_median: median(&mut build),
        serialize_us_median: median(&mut ser),
        total_us_median: median(&mut total),
        payload_bytes: payload,
    }
}

#[test]
fn snapshot_generation_performance_baseline() {
    let cases = [
        measure("empty", 0, 0),
        measure("8-track", 8, 1),
        measure("64-track", 64, 1),
        measure("64-track-heavy-8clips", 64, 8),
    ];

    let mut json = String::from(
        "{\n  \"note\": \"query_state-equivalent pipeline: one EngineSnapshot -> overview + all track details + history -> JSON. Times are medians of 30 iterations, microseconds. RT-safety: snapshot() is an Arc structural clone on the Service thread; no audio RT lock held.\",\n  \"cases\": [\n",
    );
    for (i, m) in cases.iter().enumerate() {
        json.push_str(&format!(
            "    {{ \"label\": \"{}\", \"tracks\": {}, \"clips_per_track\": {}, \"snapshot_us_median\": {:.2}, \"build_views_us_median\": {:.2}, \"serialize_us_median\": {:.2}, \"total_us_median\": {:.2}, \"payload_bytes\": {} }}{}\n",
            m.label, m.tracks, m.clips_per_track, m.snapshot_us_median, m.build_views_us_median,
            m.serialize_us_median, m.total_us_median, m.payload_bytes,
            if i + 1 < cases.len() { "," } else { "" }
        ));
        println!(
            "PERF {} tracks={} clips/tr={} snapshot={:.1}us build={:.1}us serialize={:.1}us total={:.1}us payload={}B",
            m.label,
            m.tracks,
            m.clips_per_track,
            m.snapshot_us_median,
            m.build_views_us_median,
            m.serialize_us_median,
            m.total_us_median,
            m.payload_bytes
        );
    }
    json.push_str("  ]\n}\n");

    let out = std::env::var("FLOAT_PERF_OUT")
        .unwrap_or_else(|_| "../../target/performance.json".to_owned());
    std::fs::write(&out, json).ok();

    // Hard invariant: the whole atomic build+serialize must stay well under a
    // 60fps frame budget (16.6ms) even at 64 heavy tracks, so a query_state
    // never meaningfully stalls the UI thread.
    let heavy = cases.last().unwrap();
    assert!(
        heavy.total_us_median < 16_000.0,
        "64-track-heavy query_state pipeline {:.1}us must stay under one 60fps frame (16.6ms)",
        heavy.total_us_median
    );
}
