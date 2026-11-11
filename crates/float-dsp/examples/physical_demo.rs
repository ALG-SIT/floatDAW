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
    let id = env::args().nth(1).unwrap_or_else(|| "float.pluck".into());
    let registration = float_dsp::physical::registration(&id).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "unknown physical instrument")
    })?;
    let model_parameter = registration.parameters.iter().find(|p| p.id == "model");
    let (first, last) = model_parameter.map_or((0, 0), |p| (p.min as i32, p.max as i32));
    for model in first..=last {
        let mut instrument = PhysicalInstrument::new(&id, 48_000).unwrap();
        if model_parameter.is_some() {
            instrument.set_parameter("model", f64::from(model));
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
        let notes = if id == "float.brass" {
            // Concert-pitch idiomatic registers: trumpet, tenor trombone, horn.
            let root = [60, 48, 53][model as usize];
            [0, 7, 12, 9, 7, 4, 2, 0, 5, 9, 12, 14, 12, 9, 7, 0].map(|n| root + n)
        } else {
            [
                48, 55, 60, 64, 67, 64, 60, 55, 50, 57, 62, 65, 69, 65, 62, 57,
            ]
        };
        for i in 0..frames {
            if i % 24_000 == 0 && i / 24_000 < notes.len() {
                instrument.note_on(
                    notes[i / 24_000],
                    if id == "float.brass" {
                        [60, 85, 110, 100, 127, 90, 75, 65][(i / 24_000) % 8]
                    } else {
                        100
                    },
                );
            }
            if i >= 22_000 && (i - 22_000) % 24_000 == 0 && (i - 22_000) / 24_000 < notes.len() {
                instrument.note_off(notes[(i - 22_000) / 24_000]);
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
