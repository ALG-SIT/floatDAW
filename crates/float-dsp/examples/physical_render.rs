//! Renders a scripted performance of any registered physical instrument to a stereo WAV file.
//!
//! Usage: `physical_render <instrument-id> <events.txt> <out.wav> [sample_rate] [24|f32]`.
//! Event lines are `<seconds> on <note> <velocity>`, `<seconds> off <note>`,
//! `<seconds> cc <controller> <value>`, `<seconds> bend <0..16383>`,
//! `<seconds> pressure <value>`, `<seconds> param <id> <value>` and
//! `<seconds> end`. Lines starting with `#` are ignored. The example only uses
//! the public instrument surface, so the same script renders any revision.
use float_dsp::physical::PhysicalInstrument;
use std::{
    env, fs,
    io::{self, BufWriter, Write},
};

enum Event {
    On(u8, u8),
    Off(u8),
    Cc(u8, u8),
    Bend(u16),
    Pressure(u8),
    Param(String, f64),
    End,
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message.to_owned())
}

fn parse(text: &str) -> io::Result<Vec<(f64, Event)>> {
    let mut events = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.is_empty() || fields[0].starts_with('#') {
            continue;
        }
        let number = |i: usize| -> io::Result<f64> {
            fields
                .get(i)
                .and_then(|f| f.parse::<f64>().ok())
                .ok_or_else(|| invalid(line))
        };
        let time = number(0)?;
        let event = match fields.get(1).copied() {
            Some("on") => Event::On(number(2)? as u8, number(3)? as u8),
            Some("off") => Event::Off(number(2)? as u8),
            Some("cc") => Event::Cc(number(2)? as u8, number(3)? as u8),
            Some("bend") => Event::Bend(number(2)? as u16),
            Some("pressure") => Event::Pressure(number(2)? as u8),
            Some("param") => Event::Param(
                fields.get(2).ok_or_else(|| invalid(line))?.to_string(),
                number(3)?,
            ),
            Some("end") => Event::End,
            _ => return Err(invalid(line)),
        };
        events.push((time, event));
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(events)
}

fn main() -> io::Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 4 {
        return Err(invalid(
            "usage: <instrument-id> <events.txt> <out.wav> [rate] [24|f32]",
        ));
    }
    let events = parse(&fs::read_to_string(&args[2])?)?;
    let rate: u32 = args.get(4).and_then(|v| v.parse().ok()).unwrap_or(48_000);
    let float = args.get(5).is_some_and(|v| v == "f32");
    let mut instrument =
        PhysicalInstrument::new(&args[1], rate).ok_or_else(|| invalid("unknown instrument"))?;
    let mut samples: Vec<f32> = Vec::new();
    let mut next = 0;
    let mut frame = 0_u64;
    'render: loop {
        while next < events.len() && events[next].0 * f64::from(rate) <= frame as f64 {
            match &events[next].1 {
                Event::On(note, velocity) => instrument.note_on(*note, *velocity),
                Event::Off(note) => instrument.note_off(*note),
                Event::Cc(controller, value) => instrument.control_change(*controller, *value),
                Event::Bend(value) => instrument.pitch_bend(*value),
                Event::Pressure(value) => instrument.channel_pressure(*value),
                Event::Param(id, value) => {
                    instrument.set_parameter(id, *value);
                }
                Event::End => break 'render,
            }
            next += 1;
        }
        if next >= events.len() {
            break;
        }
        let (mut l, mut r) = (0.0, 0.0);
        instrument.process_frame(&mut l, &mut r);
        samples.push(l);
        samples.push(r);
        frame += 1;
    }
    let (bytes_per_sample, format): (u16, u16) = if float { (4, 3) } else { (3, 1) };
    let bytes = (samples.len() * usize::from(bytes_per_sample)) as u32;
    let mut file = BufWriter::new(fs::File::create(&args[3])?);
    file.write_all(b"RIFF")?;
    file.write_all(&(36 + bytes).to_le_bytes())?;
    file.write_all(b"WAVEfmt ")?;
    file.write_all(&16_u32.to_le_bytes())?;
    file.write_all(&format.to_le_bytes())?;
    file.write_all(&2_u16.to_le_bytes())?;
    file.write_all(&rate.to_le_bytes())?;
    file.write_all(&(rate * 2 * u32::from(bytes_per_sample)).to_le_bytes())?;
    file.write_all(&(2 * bytes_per_sample).to_le_bytes())?;
    file.write_all(&(8 * bytes_per_sample).to_le_bytes())?;
    file.write_all(b"data")?;
    file.write_all(&bytes.to_le_bytes())?;
    for sample in samples {
        if float {
            file.write_all(&sample.to_le_bytes())?;
        } else {
            let value = (f64::from(sample.clamp(-1.0, 1.0)) * 8_388_607.0).round() as i32;
            file.write_all(&value.to_le_bytes()[..3])?;
        }
    }
    file.flush()
}
