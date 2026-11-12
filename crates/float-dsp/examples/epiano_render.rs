//! Renders `float.epiano` analysis probes and idiomatic demo phrases.
//!
//! ```sh
//! cargo run --release -p float-dsp --example epiano_render -- notes <dir> [rate]
//! cargo run --release -p float-dsp --example epiano_render -- demo <dir> [suffix]
//! cargo run --release -p float-dsp --example epiano_render -- extras <dir> [rate]
//! ```
//! Only the public `PhysicalInstrument` interface is used, so the same file
//! renders an older revision for A/B comparison.
use float_dsp::physical::PhysicalInstrument;
use std::{
    env,
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::Path,
};

const MODELS: [&str; 2] = ["tine", "reed"];

#[derive(Clone, Copy)]
enum Kind {
    On(u8, u8),
    Off(u8),
    Pedal(bool),
    Parameter(&'static str, f64),
}
type Event = (f64, Kind);

fn write_wav(path: &Path, rate: u32, frames: &[[f32; 2]], float: bool) -> io::Result<()> {
    let mut file = BufWriter::new(File::create(path)?);
    let width: u32 = if float { 4 } else { 3 };
    let bytes = frames.len() as u32 * 2 * width;
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + bytes).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16_u32.to_le_bytes())?;
    file.write_all(&(if float { 3_u16 } else { 1 }).to_le_bytes())?;
    file.write_all(&2_u16.to_le_bytes())?;
    file.write_all(&rate.to_le_bytes())?;
    file.write_all(&(rate * 2 * width).to_le_bytes())?;
    file.write_all(&((2 * width) as u16).to_le_bytes())?;
    file.write_all(&((8 * width) as u16).to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&bytes.to_le_bytes())?;
    for frame in frames {
        for &v in frame {
            if float {
                file.write_all(&v.to_le_bytes())?;
            } else {
                let q = (f64::from(v.clamp(-1.0, 1.0)) * 8_388_607.0).round() as i32;
                file.write_all(&q.to_le_bytes()[..3])?;
            }
        }
    }
    file.flush()
}

fn render(model: usize, rate: u32, seconds: f64, events: &[Event]) -> Vec<[f32; 2]> {
    let mut p = PhysicalInstrument::new("float.epiano", rate).unwrap();
    p.set_parameter("model", model as f64);
    let mut events: Vec<(usize, Kind)> = events
        .iter()
        .map(|(t, k)| ((t * f64::from(rate)).round() as usize, *k))
        .collect();
    events.sort_by_key(|e| e.0);
    let mut next = 0;
    let total = (seconds * f64::from(rate)) as usize;
    let mut out = Vec::with_capacity(total);
    for i in 0..total {
        while next < events.len() && events[next].0 <= i {
            match events[next].1 {
                Kind::On(n, v) => p.note_on(n, v),
                Kind::Off(n) => p.note_off(n),
                Kind::Pedal(down) => p.control_change(64, if down { 127 } else { 0 }),
                Kind::Parameter(id, value) => {
                    p.set_parameter(id, value);
                }
            }
            next += 1;
        }
        let (mut l, mut r) = (0.0, 0.0);
        p.process_frame(&mut l, &mut r);
        out.push([l, r]);
    }
    out
}

fn note(events: &mut Vec<Event>, time: f64, length: f64, key: u8, velocity: u8) {
    events.push((time, Kind::On(key, velocity)));
    events.push((time + length, Kind::Off(key)));
}

/// Slow soul ballad for the tine piano: pedalled rootless voicings, a singing
/// right hand, ghosted inner notes and two hard "bark" accents.
fn tine_phrase() -> (f64, Vec<Event>) {
    let mut e = vec![
        (0.0, Kind::Parameter("tremolo_depth", 0.35)),
        (0.0, Kind::Parameter("tremolo_rate", 4.6)),
    ];
    let beat = 60.0 / 72.0;
    let b = |n: f64| n * beat;
    // (bar start beat, bass, voicing)
    let bars: [(f64, u8, [u8; 4]); 5] = [
        (0.0, 41, [57, 60, 64, 67]),  // Fmaj9
        (4.0, 40, [55, 59, 62, 66]),  // Em9
        (8.0, 38, [53, 57, 60, 64]),  // Dm9
        (12.0, 43, [53, 57, 59, 64]), // G13
        (16.0, 36, [52, 55, 59, 62]), // Cmaj9
    ];
    for (i, (start, bass, voicing)) in bars.iter().enumerate() {
        e.push((b(*start) + 0.02, Kind::Pedal(true)));
        e.push((b(*start + 3.85), Kind::Pedal(false)));
        note(&mut e, b(*start), b(1.4), *bass, 70);
        note(&mut e, b(*start + 2.5), b(1.0), *bass + 12, 52);
        // Slightly rolled chord, soft; then a syncopated re-strike.
        for (k, &key) in voicing.iter().enumerate() {
            let roll = 0.012 * k as f64;
            note(&mut e, b(*start) + roll, b(1.3), key, 58 + 4 * k as u8);
            let accent = if i == 1 || i == 3 { 112 } else { 76 };
            note(&mut e, b(*start + 1.5) + roll * 0.5, b(0.8), key, accent);
        }
    }
    // Right-hand melody (beats, length in beats, key, velocity).
    let melody: [(f64, f64, u8, u8); 22] = [
        (0.5, 0.5, 72, 84),
        (1.0, 1.0, 76, 92),
        (2.0, 0.5, 74, 70),
        (2.5, 1.4, 72, 88),
        (4.5, 0.25, 71, 64),
        (4.75, 0.25, 74, 72),
        (5.0, 1.0, 78, 104),
        (6.0, 0.5, 76, 80),
        (6.5, 1.3, 71, 76),
        (8.5, 0.5, 69, 82),
        (9.0, 0.5, 72, 90),
        (9.5, 0.5, 76, 98),
        (10.0, 1.5, 81, 110),
        (11.5, 0.5, 77, 72),
        (12.5, 0.33, 76, 86),
        (12.83, 0.33, 79, 96),
        (13.17, 0.33, 83, 108),
        (13.5, 1.0, 88, 120),
        (14.5, 0.5, 86, 84),
        (15.0, 0.9, 81, 74),
        (16.5, 0.5, 79, 68),
        (17.0, 2.8, 83, 80),
    ];
    for (start, length, key, velocity) in melody {
        note(&mut e, b(start), b(length), key, velocity);
    }
    // Low octave bark to close.
    note(&mut e, b(19.0), b(2.5), 24 + 12, 118);
    note(&mut e, b(19.0), b(2.5), 48, 110);
    (b(20.0) + 4.0, e)
}

/// Mid-tempo detached comping for the reed piano: left-hand riff, stabbed
/// seventh chords with ghost notes, and a blues lick with crushed grace notes.
fn reed_phrase() -> (f64, Vec<Event>) {
    let mut e = vec![
        (0.0, Kind::Parameter("tremolo_depth", 0.3)),
        (0.0, Kind::Parameter("tremolo_rate", 5.6)),
        (0.0, Kind::Parameter("stereo_width", 0.0)),
    ];
    let beat = 60.0 / 104.0;
    let b = |n: f64| n * beat;
    let roots: [u8; 8] = [40, 40, 45, 40, 47, 45, 40, 40]; // E7 A7 B7 blues-ish
    for (bar, &root) in roots.iter().enumerate() {
        let start = bar as f64 * 4.0;
        // Left-hand riff: root, fifth, sixth, flat seventh in eighths.
        let riff = [0_u8, 0, 7, 9, 10, 9, 7, 4];
        for (k, step) in riff.iter().enumerate() {
            let velocity = if k % 2 == 0 { 96 } else { 68 };
            note(
                &mut e,
                b(start + 0.5 * k as f64),
                b(0.38),
                root + step,
                velocity,
            );
        }
        // Right-hand stabs on the off-beats: third, flat seventh, ninth.
        let chord = [root + 16, root + 22, root + 26];
        for (k, (at, length, velocity)) in [
            (0.5, 0.2, 100_u8),
            (1.5, 0.2, 82),
            (2.25, 0.15, 60),
            (2.5, 0.9, 116),
        ]
        .into_iter()
        .enumerate()
        {
            if bar >= 6 && k == 3 {
                continue;
            }
            for (j, &key) in chord.iter().enumerate() {
                note(
                    &mut e,
                    b(start + at) + 0.004 * j as f64,
                    b(length),
                    key,
                    velocity,
                );
            }
        }
    }
    // Blues lick over bars 7-8.
    let lick: [(f64, f64, u8, u8); 14] = [
        (26.0, 0.08, 75, 80),
        (26.08, 0.42, 76, 112),
        (26.5, 0.25, 79, 100),
        (26.75, 0.25, 81, 104),
        (27.0, 0.08, 82, 84),
        (27.08, 0.42, 83, 118),
        (27.5, 0.25, 81, 96),
        (27.75, 0.25, 79, 90),
        (28.0, 0.33, 76, 108),
        (28.33, 0.33, 74, 88),
        (28.67, 0.33, 71, 96),
        (29.0, 0.08, 67, 76),
        (29.08, 0.9, 68, 110),
        (30.0, 2.0, 64, 100),
    ];
    for (start, length, key, velocity) in lick {
        note(&mut e, b(start), b(length), key, velocity);
    }
    note(&mut e, b(30.0), b(2.0), 52, 104);
    note(&mut e, b(30.0), b(2.0), 56, 96);
    note(&mut e, b(30.0), b(2.0), 62, 96);
    (b(32.0) + 2.5, e)
}

fn demo(dir: &Path, suffix: &str) -> io::Result<()> {
    for (model, name) in MODELS.iter().enumerate() {
        let (seconds, events) = if model == 0 {
            tine_phrase()
        } else {
            reed_phrase()
        };
        let audio = render(model, 48_000, seconds, &events);
        write_wav(
            &dir.join(format!("{name}_phrase_{suffix}.wav")),
            48_000,
            &audio,
            false,
        )?;
        // Velocity ladder on one middle note.
        let key = if model == 0 { 62 } else { 61 };
        let mut events = Vec::new();
        for (i, velocity) in [12_u8, 28, 44, 60, 76, 92, 108, 127]
            .into_iter()
            .enumerate()
        {
            note(&mut events, 0.1 + 1.6 * i as f64, 1.3, key, velocity);
        }
        let audio = render(model, 48_000, 13.5, &events);
        write_wav(
            &dir.join(format!("{name}_velocity_{suffix}.wav")),
            48_000,
            &audio,
            false,
        )?;
        // Low, middle and high ringing notes, soft then hard, each damped.
        let keys: [u8; 3] = if model == 0 {
            [33, 60, 88]
        } else {
            [36, 60, 86]
        };
        let mut events = Vec::new();
        for (i, key) in keys.into_iter().enumerate() {
            note(&mut events, 0.1 + 9.0 * i as f64, 4.0, key, 60);
            note(&mut events, 4.6 + 9.0 * i as f64, 4.0, key, 118);
        }
        let audio = render(model, 48_000, 27.5, &events);
        write_wav(
            &dir.join(format!("{name}_registers_{suffix}.wav")),
            48_000,
            &audio,
            false,
        )?;
    }
    Ok(())
}

fn notes(dir: &Path, rate: u32) -> io::Result<()> {
    let keys: [&[u8]; 2] = [
        &[29, 35, 45, 55, 62, 71, 76, 86, 96],
        &[33, 45, 52, 61, 68, 73, 80, 85],
    ];
    for (model, name) in MODELS.iter().enumerate() {
        for &key in keys[model] {
            for velocity in [20_u8, 50, 80, 105, 127] {
                let audio = render(model, rate, 6.0, &[(0.0, Kind::On(key, velocity))]);
                write_wav(
                    &dir.join(format!("{name}_n{key}_v{velocity}.wav")),
                    rate,
                    &audio,
                    true,
                )?;
            }
        }
    }
    Ok(())
}

/// Release, repetition, chord and highest-note probes at one sample rate.
fn extras(dir: &Path, rate: u32) -> io::Result<()> {
    for (model, name) in MODELS.iter().enumerate() {
        for key in [36_u8, 60, 84] {
            let mut events = Vec::new();
            note(&mut events, 0.0, 1.0, key, 100);
            let audio = render(model, rate, 2.5, &events);
            write_wav(
                &dir.join(format!("{name}_release_n{key}.wav")),
                rate,
                &audio,
                true,
            )?;
        }
        let mut events = Vec::new();
        for i in 0..16 {
            note(&mut events, 0.125 * f64::from(i), 0.1, 60, 100);
        }
        let audio = render(model, rate, 3.0, &events);
        write_wav(&dir.join(format!("{name}_repeat.wav")), rate, &audio, true)?;
        let mut events = Vec::new();
        for key in [36_u8, 43, 48, 52, 55, 59, 60, 64, 67, 72] {
            events.push((0.0, Kind::On(key, 127)));
        }
        let audio = render(model, rate, 3.0, &events);
        write_wav(&dir.join(format!("{name}_chord.wav")), rate, &audio, true)?;
        for key in [84_u8, 96, 100] {
            let audio = render(model, rate, 1.5, &[(0.0, Kind::On(key, 127))]);
            write_wav(
                &dir.join(format!("{name}_high_n{key}.wav")),
                rate,
                &audio,
                true,
            )?;
        }
    }
    Ok(())
}

/// Prints single-note peak levels in dBFS across the keyboard.
fn levels(rate: u32) {
    for (model, name) in MODELS.iter().enumerate() {
        for key in (24_u8..=108).step_by(4) {
            print!("{name} n{key}");
            for velocity in [20_u8, 60, 100, 127] {
                let audio = render(model, rate, 1.0, &[(0.0, Kind::On(key, velocity))]);
                let peak = audio.iter().fold(0.0_f32, |m, f| m.max(f[0].abs()));
                print!(" {:6.1}", 20.0 * peak.log10());
            }
            println!();
        }
    }
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (Some(command), Some(dir)) = (args.first(), args.get(1)) else {
        eprintln!("usage: epiano_render <notes|demo|extras> <dir> [rate|suffix]");
        return Ok(());
    };
    let dir = Path::new(dir);
    fs::create_dir_all(dir)?;
    let third = args.get(2).map(String::as_str);
    let rate = third.and_then(|v| v.parse().ok()).unwrap_or(48_000);
    match command.as_str() {
        "notes" => notes(dir, rate),
        "demo" => demo(dir, third.unwrap_or("after")),
        "extras" => extras(dir, rate),
        "levels" => {
            levels(rate);
            Ok(())
        }
        _ => Ok(()),
    }
}
