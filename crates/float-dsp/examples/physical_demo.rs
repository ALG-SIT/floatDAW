//! Renders one phrase per registered model to FLOAT_PHYSICAL_DEMO_OUT.
use float_dsp::physical::PhysicalInstrument;
use std::{
    env,
    fs::{self, File},
    io::{self, Write},
    path::Path,
};
fn main() -> io::Result<()> {
    let output =
        env::var("FLOAT_PHYSICAL_DEMO_OUT").unwrap_or_else(|_| "tmp/physical-p1/demo".into());
    fs::create_dir_all(&output)?;
    let ids: Vec<String> = env::args().skip(1).collect();
    if ids.is_empty() {
        for registration in float_dsp::physical::REGISTRY {
            render(&output, registration.id)?;
        }
    } else {
        for id in ids {
            render(&output, &id)?;
        }
    }
    Ok(())
}
fn render(output: &str, id: &str) -> io::Result<()> {
    let registration = float_dsp::physical::registration(id).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "unknown physical instrument")
    })?;
    let model_parameter = registration.parameters.iter().find(|p| p.id == "model");
    let (first, last) = model_parameter.map_or((0, 0), |p| (p.min as i32, p.max as i32));
    for model in first..=last {
        let mut instrument = PhysicalInstrument::new(id, 48_000).unwrap();
        if model_parameter.is_some() {
            instrument.set_parameter("model", f64::from(model));
        }
        if id == "float.epiano" {
            instrument.set_parameter("tremolo_depth", 0.25);
            instrument.set_parameter("drive", if model == 1 { 0.18 } else { 0.04 });
        }
        if id == "float.strings" {
            instrument.set_parameter("mono_legato", 1.0);
            instrument.set_parameter("ensemble", 0.35);
            instrument.set_parameter("vibrato", 14.0);
            instrument.set_parameter("vibrato_delay", 0.22);
        }
        let frames = 48_000 * 10;
        let mut file = File::create(Path::new(&output).join(format!("{}-{}.wav", id, model)))?;
        let bytes = (frames * 4) as u32;
        file.write_all(b"RIFF")?;
        file.write_all(&(36 + bytes).to_le_bytes())?;
        file.write_all(b"WAVEfmt ")?;
        file.write_all(&16_u32.to_le_bytes())?;
        file.write_all(&1_u16.to_le_bytes())?;
        file.write_all(&2_u16.to_le_bytes())?;
        file.write_all(&48_000_u32.to_le_bytes())?;
        file.write_all(&192_000_u32.to_le_bytes())?;
        file.write_all(&4_u16.to_le_bytes())?;
        file.write_all(&16_u16.to_le_bytes())?;
        file.write_all(b"data")?;
        file.write_all(&bytes.to_le_bytes())?;
        let notes = if id == "float.piano" {
            [
                48, 55, 64, 67, 72, 67, 64, 55, 45, 52, 60, 64, 69, 64, 60, 52,
            ]
        } else if id == "float.strings" {
            let transpose = [12_i16, 5, -7, -19][model as usize];
            [
                55_i16, 57, 58, 62, 60, 58, 57, 55, 53, 55, 57, 58, 57, 53, 50, 55,
            ]
            .map(|note| (note + transpose) as u8)
        } else if id == "float.winds" {
            // Concert-pitch breath phrase, inside all three models' ranges.
            instrument.set_parameter("vibrato", 0.18);
            [
                72, 74, 76, 79, 81, 79, 76, 74, 71, 74, 77, 79, 83, 81, 77, 72,
            ]
        } else if id == "float.brass" {
            // Concert-pitch idiomatic registers: trumpet, tenor trombone, horn.
            let root = [60, 48, 53][model as usize];
            [0, 7, 12, 9, 7, 4, 2, 0, 5, 9, 12, 14, 12, 9, 7, 0].map(|n| root + n)
        } else {
            [
                48, 55, 60, 64, 67, 64, 60, 55, 50, 57, 62, 65, 69, 65, 62, 57,
            ]
        };
        let notes = notes.map(|note| {
            note + if id == "float.mallets" {
                [0, 12, 36, 7, 12][model as usize]
            } else {
                0
            }
        });
        for i in 0..frames {
            if id == "float.mallets" && model == 1 {
                if i % 96_000 == 0 {
                    instrument.control_change(64, 127);
                }
                if i % 96_000 == 84_000 {
                    instrument.control_change(64, 0);
                }
            }
            if id == "float.piano" {
                if i == 0 || i == 192_000 {
                    instrument.control_change(64, 127);
                }
                if i == 184_000 || i == 376_000 {
                    instrument.control_change(64, 0);
                }
            }

            if id == "float.epiano" && i < 384_000 {
                // Four syncopated minor/ninth voicings, alternating soft and
                // hard attacks, with a sustained low note under each chord.
                let chords = [
                    [45, 55, 60, 64, 71],
                    [50, 57, 60, 65, 69],
                    [43, 53, 57, 62, 69],
                    [48, 55, 59, 64, 67],
                ];
                let bar = i / 96_000;
                let tick = i % 96_000;
                if tick == 0 {
                    instrument.note_on(chords[bar][0], 78);
                }
                if tick == 12_000 || tick == 60_000 {
                    for &note in &chords[bar][1..] {
                        instrument.note_on(note, if tick == 12_000 { 65 } else { 120 });
                    }
                }
                if tick == 42_000 || tick == 87_000 {
                    for &note in &chords[bar][1..] {
                        instrument.note_off(note);
                    }
                }
                if tick == 90_000 {
                    instrument.note_off(chords[bar][0]);
                }
            }
            if id != "float.epiano" && i % 24_000 == 0 && i / 24_000 < notes.len() {
                instrument.note_on(
                    notes[i / 24_000],
                    if id == "float.piano" {
                        [92, 68, 80, 74, 105, 72, 78, 64][i / 24_000 % 8]
                    } else if id == "float.brass" {
                        [60, 85, 110, 100, 127, 90, 75, 65][i / 24_000 % 8]
                    } else {
                        100
                    },
                );
            }
            let note_length = if id == "float.strings" {
                26_400
            } else {
                22_000
            };
            if id != "float.epiano"
                && i >= note_length
                && (i - note_length) % 24_000 == 0
                && (i - note_length) / 24_000 < notes.len()
            {
                instrument.note_off(notes[(i - note_length) / 24_000]);
            }
            let (mut l, mut r) = (0.0, 0.0);
            instrument.process_frame(&mut l, &mut r);
            for v in [l, r] {
                file.write_all(&((v.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())?;
            }
        }
    }
    Ok(())
}
