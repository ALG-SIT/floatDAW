//! Command batch sampling for dataset generation.
//!
//! Generates a diverse set of editing actions (gain, fades, clips, and effect params) deterministically.

use float_core::{
    Batch, ClipId, Command, Db, DurationValue, Edge, Fade, FadeCurve, InstanceId, Pan, SetClipGain,
    SetEffectParam, SetFade, SetTrackParam, TrackId, TrackParam, TrimClip,
};
use rand::Rng;
use rand::SeedableRng;
use rand_chacha::ChaCha8Rng;

/// Samples a valid command batch deterministically based on the given seed.
///
/// The generated batch can modify volume, pan, fades, clip gain, trim clips,
/// or adjust parameters of an equalizer effect.
pub fn sample_batch(
    seed: u64,
    track_id: TrackId,
    clip_id: ClipId,
    effect_instance_id: InstanceId,
) -> Batch {
    let mut rng = ChaCha8Rng::seed_from_u64(seed);

    // Determine the number of commands to insert (1 to 3)
    let num_commands = rng.gen_range(1..=3);
    let mut commands = Vec::with_capacity(num_commands);
    // Trims within one batch apply in order, so a later trim may only shorten
    // the clip further; lengthening past the current extent is rejected by
    // CommandBus validation (`TrimOutOfBounds`).
    let mut clip_len: i64 = 2048;

    for _ in 0..num_commands {
        // Choose a random command category (0 to 6)
        let cmd_type = rng.gen_range(0..7);
        let command = match cmd_type {
            0 => {
                // SetClipGain: gain between -12.0 dB and 12.0 dB
                let gain_val = rng.gen_range(-12.0..12.0);
                Command::SetClipGain(SetClipGain {
                    clip: clip_id,
                    gain: Db::new(gain_val).unwrap_or(Db::UNITY),
                })
            }
            1 => {
                // SetFade Start: fade-in length between 10 and 200 samples
                let samples = rng.gen_range(10..200);
                let curve = if rng.gen_bool(0.5) {
                    FadeCurve::Linear
                } else {
                    FadeCurve::EqualPower
                };
                Command::SetFade(SetFade {
                    clip: clip_id,
                    edge: Edge::Start,
                    fade: Some(Fade::new(DurationValue::Samples(samples), curve).unwrap()),
                })
            }
            2 => {
                // SetFade End: fade-out length between 10 and 200 samples
                let samples = rng.gen_range(10..200);
                let curve = if rng.gen_bool(0.5) {
                    FadeCurve::Linear
                } else {
                    FadeCurve::EqualPower
                };
                Command::SetFade(SetFade {
                    clip: clip_id,
                    edge: Edge::End,
                    fade: Some(Fade::new(DurationValue::Samples(samples), curve).unwrap()),
                })
            }
            3 => {
                // TrimClip: trim slightly from Start or End (so we don't zero-out the clip)
                let edge = if rng.gen_bool(0.5) {
                    Edge::Start
                } else {
                    Edge::End
                };
                // Original clip is 2048 samples; trim at most 500 samples.
                // The RNG draw is unchanged so previously valid seeds keep
                // their exact batches.
                let trim_samples = rng.gen_range(0..500);
                clip_len = clip_len.min(2048 - trim_samples);
                Command::TrimClip(TrimClip {
                    clip: clip_id,
                    edge,
                    new_length: DurationValue::Samples(clip_len),
                })
            }
            4 => {
                // SetTrackParam Volume: volume between -18.0 dB and 6.0 dB
                let vol_val = rng.gen_range(-18.0..6.0);
                Command::SetTrackParam(SetTrackParam {
                    track: track_id,
                    value: TrackParam::Volume(Db::new(vol_val).unwrap_or(Db::UNITY)),
                })
            }
            5 => {
                // SetTrackParam Pan: panning between -1.0 (left) and 1.0 (right)
                let pan_val = rng.gen_range(-1.0..1.0);
                Command::SetTrackParam(SetTrackParam {
                    track: track_id,
                    value: TrackParam::Pan(Pan::new(pan_val).unwrap_or(Pan::CENTER)),
                })
            }
            6 => {
                // SetEffectParam: Edit mid EQ gain or low EQ gain
                let is_mid = rng.gen_bool(0.5);
                let param_id = if is_mid { "mid_gain_db" } else { "low_gain_db" };
                let val = rng.gen_range(-12.0..12.0);
                Command::SetEffectParam(SetEffectParam {
                    instance: effect_instance_id,
                    param_id: param_id.to_owned(),
                    value: val,
                })
            }
            _ => unreachable!(),
        };
        commands.push(command);
    }

    Batch::new(format!("sampled-batch-{}", seed), commands)
}
