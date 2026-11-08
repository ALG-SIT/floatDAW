//! Opens copies of real songs under Legacy and Music and reports PCM parity.
//!
//! Never point this at original songs: opening may write recovery state.
//!
//! ```sh
//! FLOAT_COMPAT_SONGS_DIR=<dir of *.floatproj copies> \
//!   cargo test -p float-tools --test music_song_copies_020 -- --ignored --nocapture
//! ```

use std::path::Path;

use float_tools::{
    ProjectOpenPlan, open_music_making_project_service_with_plugin_exclusions,
    open_project_service_with_plugin_exclusions, plan_project_open,
};

const BLOCK_FRAMES: usize = 512;

/// Number of 512-frame blocks rendered per song (`FLOAT_COMPAT_BLOCKS`, default 200).
fn blocks() -> usize {
    std::env::var("FLOAT_COMPAT_BLOCKS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(200)
}

fn render(song: &Path, music: bool) -> Result<Vec<f32>, String> {
    render_with_diagnostics(song, music).map(|(pcm, _)| pcm)
}

/// Renders and also reports sandbox underruns and graph generations seen,
/// which separate transport timing from DSP nondeterminism.
fn render_with_diagnostics(song: &Path, music: bool) -> Result<(Vec<f32>, String), String> {
    let plan = plan_project_open(song);
    if matches!(plan, ProjectOpenPlan::CreateNew) {
        return Err("no persisted project".into());
    }
    let opened = if music {
        open_music_making_project_service_with_plugin_exclusions(song, "0.2.0", plan, Vec::new())
    } else {
        open_project_service_with_plugin_exclusions(song, "0.2.0", plan, Vec::new())
    };
    let (service, mut rt, _) = opened.map_err(|error| format!("{error}"))?;
    if std::env::var("FLOAT_COMPAT_RENDER").is_ok_and(|mode| mode == "offline") {
        // The shared offline path waits for every sandbox block, so sandbox
        // scheduling cannot change the PCM; remaining differences are DSP.
        let frames = (blocks() * BLOCK_FRAMES) as u64;
        let rendered = service
            .render_current(0, frames)
            .map_err(|error| format!("offline render: {error}"))?;
        drop(rt);
        drop(service);
        return Ok((rendered.samples, "offline".to_owned()));
    }
    let generation_before = service
        .snapshot()
        .map(|s| s.graph_generation())
        .unwrap_or(0);
    let transport = service.transport();
    transport.seek(0);
    transport.play();
    let mut pcm = vec![0.0_f32; blocks() * BLOCK_FRAMES * 2];
    for block in pcm.chunks_mut(BLOCK_FRAMES * 2) {
        rt.process(block);
    }
    transport.stop();
    let generation_after = service
        .snapshot()
        .map(|s| s.graph_generation())
        .unwrap_or(0);
    let underruns: u64 = service
        .query_plugin_health()
        .map(|health| health.iter().map(|h| h.underruns).sum())
        .unwrap_or(0);
    drop(rt);
    drop(service);
    Ok((
        pcm,
        format!("underruns={underruns} generations={generation_before}->{generation_after}"),
    ))
}

fn compare(a: &[f32], b: &[f32]) -> String {
    let exact = a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits());
    let max = a
        .iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0_f32, f32::max);
    let first = a
        .iter()
        .zip(b)
        .position(|(x, y)| x.to_bits() != y.to_bits())
        .map_or_else(|| "-".to_owned(), |index| (index / 2).to_string());
    let rms = |values: &mut dyn Iterator<Item = f32>| {
        let (sum, count) = values.fold((0.0_f64, 0_usize), |(sum, count), value| {
            (sum + f64::from(value) * f64::from(value), count + 1)
        });
        (sum / count.max(1) as f64).sqrt()
    };
    let diff_rms = rms(&mut a.iter().zip(b).map(|(x, y)| x - y));
    let signal_rms = rms(&mut a.iter().copied());
    format!(
        "exact={exact} max_diff={max:e} diff_rms={diff_rms:.3e} signal_rms={signal_rms:.3e} first_frame={first}"
    )
}

fn selected_songs() -> Vec<std::path::PathBuf> {
    let dir = std::env::var("FLOAT_COMPAT_SONGS_DIR").expect("FLOAT_COMPAT_SONGS_DIR");
    let mut songs = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "floatproj"))
        .collect::<Vec<_>>();
    songs.sort();
    // Optional comma-separated substrings narrowing the run to selected songs.
    if let Ok(filter) = std::env::var("FLOAT_COMPAT_SONG_FILTER") {
        songs.retain(|song| {
            let name = song.file_name().unwrap().to_string_lossy();
            filter.split(',').any(|part| name.contains(part))
        });
    }
    songs
}

/// Renders each song twice per engine to separate engine differences from
/// plug-in nondeterminism: a Legacy/Legacy or Music/Music mismatch is not an
/// engine difference between the two.
#[test]
#[ignore = "requires FLOAT_COMPAT_SONGS_DIR with copies of real songs"]
fn real_song_copies_repeat_determinism() {
    for song in selected_songs() {
        let name = song.file_name().unwrap().to_string_lossy().into_owned();
        let renders = [false, false, true, true].map(|music| render_with_diagnostics(&song, music));
        if let Ok(dump) = std::env::var("FLOAT_COMPAT_DUMP_DIR") {
            // Raw interleaved little-endian f32 for offline analysis.
            for (label, render) in ["l1", "l2", "m1", "m2"].iter().zip(&renders) {
                if let Ok((pcm, _)) = render {
                    let bytes = pcm.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
                    std::fs::write(Path::new(&dump).join(format!("{name}.{label}.f32")), bytes)
                        .unwrap();
                }
            }
        }
        match &renders {
            [Ok((l1, dl1)), Ok((l2, dl2)), Ok((m1, dm1)), Ok((m2, dm2))] => println!(
                "{name}: peak={:e} LL {} | MM {} | L1M1 {} | L2M2 {} | L1[{dl1}] L2[{dl2}] M1[{dm1}] M2[{dm2}]",
                l1.iter().map(|v| v.abs()).fold(0.0_f32, f32::max),
                compare(l1, l2),
                compare(m1, m2),
                compare(l1, m1),
                compare(l2, m2)
            ),
            _ => println!(
                "{name}: render failed: {:?}",
                renders.iter().map(|r| r.as_ref().err()).collect::<Vec<_>>()
            ),
        }
    }
}

#[test]
#[ignore = "requires FLOAT_COMPAT_SONGS_DIR with copies of real songs"]
fn real_song_copies_open_under_music_and_match_legacy() {
    let songs = selected_songs();
    let mut music_refusals = Vec::new();
    for song in &songs {
        let name = song.file_name().unwrap().to_string_lossy();
        let legacy = render(song, false);
        let music = render(song, true);
        match (&legacy, &music) {
            (Ok(legacy), Ok(music)) => {
                let max = legacy
                    .iter()
                    .zip(music)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0_f32, f32::max);
                let peak = legacy.iter().map(|v| v.abs()).fold(0.0_f32, f32::max);
                let exact = legacy
                    .iter()
                    .zip(music)
                    .all(|(a, b)| a.to_bits() == b.to_bits());
                println!(
                    "{name}: both open; bit_exact={exact} max_diff={max:e} legacy_peak={peak:e}"
                );
            }
            (Ok(_), Err(error)) => {
                println!("{name}: MUSIC REFUSED: {error}");
                music_refusals.push(format!("{name}: {error}"));
            }
            (Err(legacy), Ok(_)) => println!("{name}: legacy failed ({legacy}), music opens"),
            (Err(legacy), Err(music)) => {
                println!("{name}: neither opens (legacy: {legacy}; music: {music})");
            }
        }
    }
    assert!(
        music_refusals.is_empty(),
        "songs Legacy opens must open under Music: {music_refusals:#?}"
    );
}
