//! Explicit SDK gate: AGain built from Steinberg SDK, not the protocol fixture.
use float_core::*;
use float_engine::{EngineService, PlaybackMedia};
use float_media::MediaBuffer;
use std::sync::Arc;
use std::time::Duration;

use uuid::Uuid;
#[global_allocator]
static ALLOCATOR: assert_no_alloc::AllocDisabler = assert_no_alloc::AllocDisabler;

#[test]
#[ignore = "requires SDK float-plugin-host/scanner and FLOAT_VST3_AGAIN_BUNDLE"]
fn music_sdk_again_live_effect_bypass_pcm() {
    let bundle = std::path::PathBuf::from(
        std::env::var_os("FLOAT_VST3_AGAIN_BUNDLE").expect("AGain bundle required"),
    );
    let host = std::path::PathBuf::from(
        std::env::var_os("FLOAT_PLUGIN_HOST").expect("SDK helper required"),
    );
    assert_eq!(host.file_stem().unwrap(), "float-plugin-host");
    assert!(host.is_file());
    assert!(bundle.join("Contents/MacOS/again").is_file());
    let directory = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    assert!(float_plugin::use_vst3_cache_dir(cache.path().to_path_buf()));
    let descriptors = float_plugin::Vst3Backend.scan_in(&[bundle], cache.path());
    let effect = descriptors
        .iter()
        .find(|d| d.capability == float_plugin::PluginCapability::Effect && d.name == "AGain VST3")
        .expect("real AGain class");
    let track = TrackId::from_uuid(Uuid::from_u128(0xab01));
    let master = TrackId::from_uuid(Uuid::from_u128(0xab02));
    let instance = InstanceId::from_uuid(Uuid::from_u128(0xab03));
    let media = MediaId::from_uuid(Uuid::from_u128(0xab04));
    let mut fx = EffectInstance::new(
        instance,
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: effect.plugin_id.id.clone(),
        },
        "AGain",
        0,
    );
    fx.set_param("gain".into(), 0.25);
    let clip = Clip::new(
        ClipId::from_uuid(Uuid::from_u128(0xab05)),
        ClipPlacement::Absolute {
            start: SampleTime::ZERO,
        },
        ClipExtent::samples(8192).unwrap(),
        ClipContent::Audio(
            AudioClipContent::new(media, SampleTime::ZERO, 8192, StretchMode::None).unwrap(),
        ),
        ClipFades::default(),
        Db::UNITY,
    )
    .unwrap();
    let project = Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(0xab06)),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                track,
                TrackKind::Audio,
                "Audio",
                vec![clip],
                vec![fx],
                vec![],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "Master"),
        ],
        MixerState::new(Some(master)),
        vec![MediaAsset::new(
            media,
            None,
            "media/proxy/sdk.wav",
            "sdk-fixture",
            MediaStorageMode::ProxyOnlyRecovered,
        )],
    )
    .unwrap();
    let source: Vec<f32> = (0..8192).map(|i| (i % 197 + 1) as f32 / 1024.0).collect();
    let buffers = PlaybackMedia::from([(
        media,
        MediaBuffer::new(Arc::<[f32]>::from(source.clone()), 1, 48000).unwrap(),
    )]);
    let mut service = EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        buffers,
        16,
        directory.path(),
        vec![],
    )
    .unwrap();
    let health = service.snapshot().plugin_health().to_vec();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].raw_latency, 0);
    assert_eq!(
        health[0].health,
        float_plugin_sandbox::PluginHealth::Available
    );
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    for (step, enabled) in [true, false, true].into_iter().enumerate() {
        if step > 0 {
            service
                .apply_batch(
                    Batch::new(
                        "SDK toggle",
                        vec![Command::SetEffectEnabled(SetEffectEnabled {
                            instance,
                            enabled,
                        })],
                    ),
                    ApplyContext::execute(
                        Actor::User,
                        Timestamp::new(step as i64),
                        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                    ),
                )
                .unwrap();
        }
        for block in 0..16 {
            let position = service.transport().position() as usize;
            let mut output = [0.0; 256];
            assert_no_alloc::reset_violation_count();
            assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
            assert_eq!(assert_no_alloc::violation_count(), 0);
            if block >= 12 {
                let status = service.activation_status();
                assert_eq!(
                    status.callback_active_generation,
                    Some(status.published_generation),
                    "{status:?}"
                );
                for (offset, frame) in output.chunks_exact(2).enumerate() {
                    let expected =
                        source[position + offset - 128] * if enabled { 0.25 } else { 1.0 };
                    assert!(
                        (frame[0] - expected).abs() < 1e-5 && (frame[1] - expected).abs() < 1e-5,
                        "SDK PCM step={step} offset={offset}: {frame:?} expected={expected}"
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    drop(rt);
    service.shutdown().unwrap();
}

const SYNTH_TRACK: u128 = 0xac01;
const SYNTH_INSTANCE: u128 = 0xac03;
const AGAIN_INSTANCE: u128 = 0xac04;

fn sdk_classes() -> (String, String) {
    let synth = std::path::PathBuf::from(
        std::env::var_os("FLOAT_VST3_SYNTH_BUNDLE").expect("synth bundle required"),
    );
    let again = std::path::PathBuf::from(
        std::env::var_os("FLOAT_VST3_AGAIN_BUNDLE").expect("AGain bundle required"),
    );
    let cache = tempfile::tempdir().unwrap().keep();
    assert!(float_plugin::use_vst3_cache_dir(cache.clone()));
    let descriptors = float_plugin::Vst3Backend.scan_in(&[synth, again], &cache);
    let class = |capability, name: Option<&str>| {
        descriptors
            .iter()
            .find(|d| d.capability == capability && name.is_none_or(|name| d.name == name))
            .expect("SDK class")
            .plugin_id
            .id
            .clone()
    };
    (
        class(float_plugin::PluginCapability::Instrument, None),
        class(float_plugin::PluginCapability::Effect, Some("AGain VST3")),
    )
}

/// `(start frame, length in frames, key, velocity)`; 40 ticks per frame at
/// 120 BPM / 48 kHz.
type SdkNote = (i64, i64, u8, u8);

/// One MIDI track: SDK synth, optionally followed by SDK AGain at `gain`.
///
/// `noise` overrides the synth's Noise Volume (`kParamNoiseVolume` = 1). The
/// SDK processor defaults it to 0.1 and fills its noise table with unseeded
/// libc `rand()` on every `setActive(true)`, so with noise enabled two
/// instances agree only if their processes made identical `rand()` calls.
fn sdk_synth_project(
    synth: &str,
    again: Option<(&str, f64)>,
    noise: Option<f64>,
    notes: &[SdkNote],
) -> Project {
    let len = BeatTick::new(320_000).unwrap();
    let master = TrackId::from_uuid(Uuid::from_u128(0xac02));
    let mut instrument = EffectInstance::new(
        InstanceId::from_uuid(Uuid::from_u128(SYNTH_INSTANCE)),
        PluginId {
            backend: PluginBackendKind::Vst3,
            id: synth.to_owned(),
        },
        "instrument",
        0,
    );
    if let Some(noise) = noise {
        instrument.set_param("vst3:1".into(), noise);
    }
    let mut chain = vec![instrument];
    if let Some((again, gain)) = again {
        let mut fx = EffectInstance::new(
            InstanceId::from_uuid(Uuid::from_u128(AGAIN_INSTANCE)),
            PluginId {
                backend: PluginBackendKind::Vst3,
                id: again.to_owned(),
            },
            "effect",
            0,
        );
        fx.set_param("gain".into(), gain);
        chain.push(fx);
    }
    let notes = notes
        .iter()
        .map(|&(start, frames, key, velocity)| Note {
            channel: 0,
            start: BeatTick::new(start * 40).unwrap(),
            len: BeatTick::new(frames * 40).unwrap(),
            key,
            velocity,
        })
        .collect();
    Project::new(
        ProjectMeta::new(
            1,
            ProjectId::from_uuid(Uuid::from_u128(0xac06)),
            48000,
            TempoMap::constant(48000, 120.0).unwrap(),
            TimeSignature::new(4, 4).unwrap(),
        )
        .unwrap(),
        vec![
            Track::from_parts(
                TrackId::from_uuid(Uuid::from_u128(SYNTH_TRACK)),
                TrackKind::Midi,
                "SDK synth",
                vec![
                    Clip::new(
                        ClipId::from_uuid(Uuid::from_u128(0xac05)),
                        ClipPlacement::Musical {
                            start: BeatTick::ZERO,
                        },
                        ClipExtent::Musical { len },
                        ClipContent::Midi(MidiClipContent {
                            notes,
                            events: Vec::new(),
                            local_start: BeatTick::ZERO,
                            local_len: len,
                        }),
                        ClipFades::default(),
                        Db::UNITY,
                    )
                    .unwrap(),
                ],
                chain,
                vec![],
                TrackMixState::default(),
            ),
            Track::new(master, TrackKind::Master, "Master"),
        ],
        MixerState::new(Some(master)),
        vec![],
    )
    .unwrap()
}

fn sdk_service(project: Project, directory: &std::path::Path) -> EngineService {
    EngineService::new_music_making_with_plugin_exclusions(
        CommandBus::new(project),
        PlaybackMedia::new(),
        64,
        directory,
        vec![],
    )
    .unwrap()
}

fn offline_reference(project: Project, directory: &std::path::Path, frames: u64) -> Vec<f32> {
    let service = sdk_service(project, directory);
    let audio = service.render_current(0, frames).unwrap().samples;
    service.shutdown().unwrap();
    audio
}

fn first_audible_frame(samples: &[f32]) -> Option<usize> {
    samples
        .chunks_exact(2)
        .position(|frame| frame.iter().any(|x| x.abs() > 1e-6))
}

/// Plays `window` frames on a fresh instance in `frames`-sized callbacks,
/// applying `edit(block)` before the callback of that block. Returns the
/// interleaved live stream and, per callback, whether the callback had adopted
/// the latest published graph.
fn play_live_frames(
    service: &mut EngineService,
    frames: usize,
    window: usize,
    mut edit: impl FnMut(&mut EngineService, usize),
) -> (Vec<f32>, Vec<bool>) {
    service.transport().seek(0);
    service.transport().play();
    let mut rt = service.take_rt_processor().unwrap();
    let mut live = Vec::with_capacity(window * 2);
    let mut adopted = Vec::new();
    let mut output = vec![0.0; frames * 2];
    for block in 0..window / frames {
        edit(service, block);
        output.fill(0.0);
        assert_no_alloc::reset_violation_count();
        assert_no_alloc::assert_no_alloc(|| rt.process(&mut output));
        assert_eq!(assert_no_alloc::violation_count(), 0);
        let status = service.activation_status();
        adopted.push(status.callback_active_generation == Some(status.published_generation));
        live.extend_from_slice(&output);
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(rt);
    service.transport().stop();
    (live, adopted)
}

fn best_lag(live: &[f32], reference: &[f32]) -> (usize, f32) {
    let frames = live.len().min(reference.len()) / 2;
    (0..=512)
        .map(|lag| {
            let error = (lag..frames)
                .flat_map(|frame| {
                    (0..2).map(move |c| {
                        (live[frame * 2 + c] - reference[(frame - lag) * 2 + c]).abs()
                    })
                })
                .fold(0.0, f32::max);
            (lag, error)
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
}

/// Independent controls: separate instances, offline/offline, live/live and
/// live/offline at 64- and 128-frame callbacks, with SDK default noise and
/// with Noise Volume 0. Prints (best lag, max error) for each pair.
#[test]
#[ignore = "diagnostic: requires SDK float-plugin-host and synth bundle"]
fn music_sdk_synth_instance_determinism_diagnostic() {
    let (synth, _) = sdk_classes();
    for noise in [None, Some(0.0)] {
        let directory = tempfile::tempdir().unwrap();
        let project = || sdk_synth_project(&synth, None, noise, &[(512, 2400, 69, 100)]);
        let offline = offline_reference(project(), directory.path(), 4096);
        let offline_repeat = offline_reference(project(), directory.path(), 4096);
        let mut live = Vec::new();
        for frames in [128, 128, 64] {
            let mut service = sdk_service(project(), directory.path());
            live.push(play_live_frames(&mut service, frames, 4096, |_, _| {}).0);
            service.shutdown().unwrap();
        }
        eprintln!(
            "noise={noise:?} onset offline {:?} live {:?}; offline/offline {:?}; live128/live128 {:?}; live128/offline {:?}; live64/offline {:?}; live64/live128 {:?}",
            first_audible_frame(&offline),
            first_audible_frame(&live[0]),
            best_lag(&offline_repeat, &offline),
            best_lag(&live[1], &live[0]),
            best_lag(&live[0], &offline),
            best_lag(&live[2], &offline),
            best_lag(&live[2], &live[0]),
        );
    }
}

/// Post-instrument SDK AGain bypass on a held SDK synth note, judged against
/// the deterministic (Noise Volume 0) pre-FX synth stream `r`.
///
/// The track's timeline MIDI also reaches AGain (it has an event input), and
/// SDK AGain applies `gain - lastNoteOnVelocity`, reset to 0 by note-off
/// (again.cpp). Note A (velocity 32) is held across the whole edit sequence;
/// note B (velocity 100) starts and ends while AGain is bypassed. Therefore:
/// - active before bypass: `(0.5 - 32/127) * r[t - 128]`;
/// - bypassed: dry `r[t - 128]`, through the same fixed staged latency;
/// - active again: `0.5 * r[t - 128]` only if AGain's state, context and
///   events continued while bypassed (a dropped note-on/off would leave the
///   reduction at 32/127 or 100/127);
/// - after A's note-off, the tail and final silence follow `0.5 * r`.
///
/// Each graph swap starts the RT processor's existing master de-click: from
/// the last output frame `f` to the new output `y` as `f + (y - f) * k / 720`
/// over 15 ms (`runtime.rs`). It is reproduced exactly, not tolerated.
#[test]
#[ignore = "requires SDK float-plugin-host, synth and AGain bundles"]
fn music_sdk_synth_post_fx_bypass_held_note_contract() {
    const BLOCK: usize = 128;
    const WINDOW: usize = 48 * BLOCK;
    // Staged foreign FIFO latency of the post-instrument stage; the same
    // 128 frames the audio-only SDK AGain gate observes.
    const LATENCY: usize = 128;
    const DECLICK: usize = 48_000 * 15 / 1_000;
    const EDITS: [(usize, bool); 2] = [(12, false), (24, true)];
    let (synth, again) = sdk_classes();
    let notes = [(512, 4608, 69, 32), (1536, 1024, 72, 100)];
    let directory = tempfile::tempdir().unwrap();
    let reference = offline_reference(
        sdk_synth_project(&synth, None, Some(0.0), &notes),
        directory.path(),
        WINDOW as u64,
    );
    let mut service = sdk_service(
        sdk_synth_project(&synth, Some((&again, 0.5)), Some(0.0), &notes),
        directory.path(),
    );
    let (live, adopted) = play_live_frames(&mut service, BLOCK, WINDOW, |service, block| {
        if let Some(&(_, enabled)) = EDITS.iter().find(|(at, _)| *at == block) {
            service
                .apply_batch(
                    Batch::new(
                        "SDK post-instrument FX bypass",
                        vec![Command::SetEffectEnabled(SetEffectEnabled {
                            instance: InstanceId::from_uuid(Uuid::from_u128(AGAIN_INSTANCE)),
                            enabled,
                        })],
                    ),
                    ApplyContext::execute(
                        Actor::User,
                        Timestamp::new(block as i64),
                        CommandPolicy::for_level(PermissionLevel::ExecuteSafe, 16),
                    ),
                )
                .unwrap();
        }
    });
    service.shutdown().unwrap();
    // The edited graph is adopted by the callback that follows the edit.
    for (block, _) in EDITS {
        assert!(
            adopted[block],
            "edit at block {block} was not adopted by its callback"
        );
    }
    let held_gain = 0.5_f32 - 32.0_f32 / 127.0_f32;
    let regime = |frame: usize| match frame / BLOCK {
        0..12 => ("active, A held", held_gain, None),
        12..24 => ("bypassed, A held, B on/off", 1.0, Some(12 * BLOCK)),
        _ => ("active again, A held then released", 0.5, Some(24 * BLOCK)),
    };
    for (name, frames) in [
        ("active, A held", 7 * BLOCK..12 * BLOCK),
        (
            "bypassed, A held, B on/off",
            12 * BLOCK + DECLICK..24 * BLOCK,
        ),
        ("active again, A held", 24 * BLOCK + DECLICK..41 * BLOCK),
    ] {
        assert!(
            reference[(frames.start - LATENCY) * 2..(frames.end - LATENCY) * 2]
                .iter()
                .any(|x| x.abs() > 1e-3),
            "{name}: pre-FX reference must be audible, or the oracle is vacuous"
        );
    }
    for frame in 7 * BLOCK..WINDOW {
        let (name, gain, swap) = regime(frame);
        for channel in 0..2 {
            let target = reference[(frame - LATENCY) * 2 + channel] * gain;
            let expected = match swap {
                Some(start) if frame < start + DECLICK => {
                    let from = live[(start - 1) * 2 + channel];
                    from + (target - from) * ((frame - start) as f32 / DECLICK as f32)
                }
                _ => target,
            };
            let actual = live[frame * 2 + channel];
            assert!(
                (actual - expected).abs() <= 1e-6,
                "{name}: frame {frame} ch {channel}: {actual} vs {expected}"
            );
        }
    }
    // A's note-off reached the vendor: the stream ends in true silence.
    assert!(live[46 * BLOCK * 2..].iter().all(|x| *x == 0.0));
}
