//! Render the factory songs through the normal engine for arrangement review.
use std::{error::Error, path::PathBuf, sync::Arc};

fn main() -> Result<(), Box<dyn Error>> {
    let output = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("provide a fresh output directory")?,
    );
    std::fs::create_dir_all(&output)?;
    for id in ["pulse", "keys", "layers"] {
        let destination = output.join(id);
        let project = float_tools::create_project_from_template(
            &output,
            &format!("factory:{id}"),
            &destination,
            "review",
        )?;
        let (service, rt, _) = float_tools::open_project_service(&destination, "review")?;
        let end = float_core::BeatTick::new(128 * float_core::TICKS_PER_QUARTER)?;
        let frames = project.meta().tempo_map().beat_to_sample(end).get() as u64
            + u64::from(project.meta().sample_rate()) * 4;
        let render = service.render_current(0, frames)?;
        assert!(render.warnings.is_empty(), "{id}: {:?}", render.warnings);
        assert!(render.samples.iter().all(|sample| sample.is_finite()));
        let peak = render.samples.iter().fold(0.0_f32, |p, s| p.max(s.abs()));
        let rms = (render
            .samples
            .iter()
            .map(|s| f64::from(*s).powi(2))
            .sum::<f64>()
            / render.samples.len() as f64)
            .sqrt();
        assert!(peak < 0.99, "{id}: clipping peak={peak}");
        assert!(rms > 0.0001, "{id}: silent render");
        let mut wav = hound::WavWriter::create(
            output.join(format!("{id}.wav")),
            hound::WavSpec {
                channels: 2,
                sample_rate: render.sample_rate,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )?;
        for sample in &render.samples {
            wav.write_sample(*sample)?;
        }
        wav.finalize()?;
        println!("{id}: frames={frames} peak={peak:.6} rms={rms:.6} warnings=0");
        drop(rt);
        Arc::try_unwrap(service)
            .map_err(|_| "service still shared")?
            .shutdown()?;
    }
    Ok(())
}
