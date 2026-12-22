use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

type CacheKey = (PathBuf, u64, Option<SystemTime>, u32);
static CACHE: OnceLock<Mutex<HashMap<CacheKey, Value>>> = OnceLock::new();

/// Reads a waveform for a library entry within the approved folders.
pub fn waveform(
    settings: &crate::settings::AppSettings,
    path: &Path,
    bins: Option<u32>,
) -> Result<Value, String> {
    let path = path
        .canonicalize()
        .map_err(|_| "loop file is unavailable".to_owned())?;
    if !settings
        .library
        .loop_folders
        .iter()
        .filter_map(|root| root.canonicalize().ok())
        .any(|root| path.starts_with(root))
    {
        return Err("loop file is outside approved folders".to_owned());
    }
    let metadata = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    let bins = bins.unwrap_or(120).clamp(16, 600);
    let key = (path.clone(), metadata.len(), metadata.modified().ok(), bins);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(value) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Ok(value);
    }
    let mut reader = hound::WavReader::open(&path).map_err(|e| e.to_string())?;
    let spec = reader.spec();
    if spec.channels == 0 || spec.sample_rate == 0 {
        return Err("invalid WAV format".to_owned());
    }
    let frames = u64::from(reader.duration());
    let limit = u64::from(spec.sample_rate) * 600;
    let used = frames.min(limit);
    let mut peaks = vec![0.0_f64; bins as usize];
    let mut sums = vec![0.0_f64; bins as usize];
    let mut counts = vec![0_u64; bins as usize];
    let mut global = 0.0_f64;
    let mut record = |position: usize, sample: f64| {
        let frame = position as u64 / u64::from(spec.channels);
        if frame >= used || used == 0 {
            return;
        }
        let bin = (frame * u64::from(bins) / used) as usize;
        let sample = if sample.is_finite() { sample } else { 0.0 };
        global = global.max(sample.abs());
        peaks[bin] = peaks[bin].max(sample.abs());
        sums[bin] += sample * sample;
        counts[bin] += 1;
    };
    let max_samples = used.saturating_mul(u64::from(spec.channels)) as usize;
    match spec.sample_format {
        hound::SampleFormat::Float => {
            for (i, sample) in reader.samples::<f32>().take(max_samples).enumerate() {
                record(i, f64::from(sample.map_err(|e| e.to_string())?));
            }
        }
        hound::SampleFormat::Int => {
            let scale = 2_f64.powi(i32::from(spec.bits_per_sample) - 1);
            for (i, sample) in reader.samples::<i32>().take(max_samples).enumerate() {
                record(i, f64::from(sample.map_err(|e| e.to_string())?) / scale);
            }
        }
    }
    let rms: Vec<f64> = sums
        .iter()
        .zip(&counts)
        .map(|(sum, count)| {
            if global > 0.0 && *count > 0 {
                (sum / *count as f64).sqrt() / global
            } else {
                0.0
            }
        })
        .collect();
    if global > 0.0 {
        for peak in &mut peaks {
            *peak /= global;
        }
    }
    let value = json!({"peaks": peaks, "rms": rms, "peak": global, "duration_seconds": frames as f64 / f64::from(spec.sample_rate), "sample_rate": spec.sample_rate, "channels": spec.channels, "truncated": frames > limit});
    let mut cache = cache.lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() >= 4000
        && let Some(old) = cache.keys().next().cloned()
    {
        cache.remove(&old);
    }
    cache.insert(key, value.clone());
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn waveform_normalizes_and_rejects_outside_roots() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("loops");
        std::fs::create_dir(&root).unwrap();
        let path = root.join("test.wav");
        let spec = hound::WavSpec {
            channels: 1,
            sample_rate: 100,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        };
        let mut writer = hound::WavWriter::create(&path, spec).unwrap();
        for i in 0..100 {
            writer
                .write_sample(if i < 50 { 0_i16 } else { 16000_i16 })
                .unwrap();
        }
        writer.finalize().unwrap();
        let mut settings = crate::settings::AppSettings::default();
        settings.library.loop_folders.push(root);
        let value = waveform(&settings, &path, Some(20)).unwrap();
        assert_eq!(value["peaks"].as_array().unwrap().len(), 20);
        assert_eq!(value["peaks"][19], 1.0);
        assert_eq!(value["peaks"][0], 0.0);
        let outside = dir.path().join("outside.wav");
        std::fs::copy(&path, &outside).unwrap();
        assert!(waveform(&settings, &outside, None).is_err());
    }
}
