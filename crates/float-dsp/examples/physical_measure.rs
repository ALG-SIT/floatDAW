//! Writes raw monophonic probes for spectral and decay analysis.
use float_dsp::physical::PhysicalInstrument;
use std::{
    fs::{self, File},
    io::{self, BufWriter, Write},
};
fn main() -> io::Result<()> {
    fs::create_dir_all("tmp/physical-p1/probes")?;
    for model in 0..4 {
        for velocity in [20, 60, 100, 127] {
            let mut p = PhysicalInstrument::new("float.pluck", 48_000).unwrap();
            p.set_parameter("model", model as f64);
            p.note_on(60, velocity);
            let mut f = BufWriter::new(File::create(format!(
                "tmp/physical-p1/probes/{model}-{velocity}.f32"
            ))?);
            for _ in 0..480_000 {
                let (mut l, mut r) = (0.0, 0.0);
                p.process_frame(&mut l, &mut r);
                f.write_all(&l.to_le_bytes())?;
            }
        }
    }
    Ok(())
}
