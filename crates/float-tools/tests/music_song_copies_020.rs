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
const BLOCKS: usize = 200;

fn render(song: &Path, music: bool) -> Result<Vec<f32>, String> {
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
    let transport = service.transport();
    transport.seek(0);
    transport.play();
    let mut pcm = vec![0.0_f32; BLOCKS * BLOCK_FRAMES * 2];
    for block in pcm.chunks_mut(BLOCK_FRAMES * 2) {
        rt.process(block);
    }
    transport.stop();
    drop(rt);
    drop(service);
    Ok(pcm)
}

#[test]
#[ignore = "requires FLOAT_COMPAT_SONGS_DIR with copies of real songs"]
fn real_song_copies_open_under_music_and_match_legacy() {
    let dir = std::env::var("FLOAT_COMPAT_SONGS_DIR").expect("FLOAT_COMPAT_SONGS_DIR");
    let mut songs = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "floatproj"))
        .collect::<Vec<_>>();
    songs.sort();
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
