//! Bounded, deterministic musical descriptors. Scores are DSP evidence, not probabilities.
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Independent of index storage and embedding model versions.
pub const ANALYZER_VERSION: u32 = 2;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum KeyMode {
    Major,
    Minor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SampleKind {
    Loop,
    Oneshot,
    Unknown,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KindEstimate {
    pub value: SampleKind,
    pub basis: String,
    /// Qualitative only: tentative or unknown; no calibrated confidence is claimed.
    pub confidence: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TempoCandidate {
    pub bpm: f64,
    pub relation: String,
    /// Fraction of inter-onset intervals within 8% of their median, not probability.
    pub periodicity: f64,
    pub source: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KeyCandidate {
    pub tonic: u8,
    pub mode: KeyMode,
    /// Pearson correlation to a Krumhansl pitch-class profile, not probability.
    pub correlation: f64,
    pub source: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MusicalMetadata {
    pub analyzer_version: u32,
    pub source: String,
    pub sample_kind: KindEstimate,
    pub tempo_candidates: Vec<TempoCandidate>,
    pub key_candidates: Vec<KeyCandidate>,
    pub key_basis: String,
    pub analyzed_seconds: f64,
    pub truncated: bool,
}
impl MusicalMetadata {
    pub fn unknown(basis: &str) -> Self {
        Self {
            analyzer_version: ANALYZER_VERSION,
            source: "estimated".into(),
            sample_kind: KindEstimate {
                value: SampleKind::Unknown,
                basis: basis.into(),
                confidence: "unknown".into(),
            },
            tempo_candidates: vec![],
            key_candidates: vec![],
            key_basis: basis.into(),
            analyzed_seconds: 0.0,
            truncated: false,
        }
    }
}

static LIBRARY_ROOTS: std::sync::RwLock<Vec<std::path::PathBuf>> =
    std::sync::RwLock::new(Vec::new());

/// Registers the user's loop folders. Their own names (and everything above
/// them, e.g. "Other Loops") describe the collection, not each file, so path
/// metadata is read only from components below a registered root.
pub(crate) fn set_library_roots(roots: impl IntoIterator<Item = std::path::PathBuf>) {
    let mut expanded = Vec::new();
    for root in roots {
        if let Ok(canonical) = root.canonicalize()
            && canonical != root
        {
            expanded.push(canonical);
        }
        expanded.push(root);
    }
    if let Ok(mut current) = LIBRARY_ROOTS.write() {
        *current = expanded;
    }
}

fn path_below_library_root(path: &std::path::Path) -> std::path::PathBuf {
    LIBRARY_ROOTS
        .read()
        .ok()
        .and_then(|roots| {
            roots
                .iter()
                .filter_map(|root| path.strip_prefix(root).ok())
                .filter(|relative| relative.components().next().is_some())
                .min_by_key(|relative| relative.components().count())
                .map(std::path::Path::to_path_buf)
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// Adds path-stated metadata ahead of DSP estimates. Scores for filename
/// candidates are sentinels, not measurements or probabilities.
pub(crate) fn apply_path_metadata(m: &mut MusicalMetadata, path: &std::path::Path) {
    let path = &path_below_library_root(path);
    use std::sync::OnceLock;
    static TEMPO: OnceLock<regex::Regex> = OnceLock::new();
    static KEY: OnceLock<regex::Regex> = OnceLock::new();
    let tempo = TEMPO.get_or_init(|| {
        regex::Regex::new(
            r"(?i)(?:^|[^a-z0-9])(?:(\d{2,3})[ _-]*bpm|bpm[ _-]*(\d{2,3}))(?:$|[^a-z0-9])",
        )
        .unwrap()
    });
    let key = KEY.get_or_init(|| regex::Regex::new(r"(?i)(?:^|[ _\-\.()])([a-g])([#b]?)(?:[ _\-\.()]*)(minor|major|min|maj|m)(?:$|[ _\-\.()])").unwrap());
    let components = path
        .components()
        .rev()
        .filter_map(|c| c.as_os_str().to_str())
        .enumerate()
        .map(|(i, s)| {
            if i == 0 {
                std::path::Path::new(s)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(s)
            } else {
                s
            }
        })
        .collect::<Vec<_>>();
    for component in &components {
        if let Some(bpm) = tempo
            .captures_iter(component)
            .filter_map(|c| c.get(1).or_else(|| c.get(2)))
            .filter_map(|n| n.as_str().parse::<f64>().ok())
            .find(|b| (40.0..=300.0).contains(b))
        {
            m.tempo_candidates.retain(|c| (c.bpm - bpm).abs() > 1.5);
            m.tempo_candidates.insert(
                0,
                TempoCandidate {
                    bpm,
                    relation: "stated".into(),
                    periodicity: 1.0,
                    source: "filename".into(),
                },
            );
            break;
        }
    }
    for component in &components {
        if let Some(c) = key.captures(component) {
            let base: i32 = match c[1].to_ascii_lowercase().as_str() {
                "c" => 0,
                "d" => 2,
                "e" => 4,
                "f" => 5,
                "g" => 7,
                "a" => 9,
                _ => 11,
            };
            let accidental = match c[2].to_ascii_lowercase().as_str() {
                "#" => 1,
                "b" => -1,
                _ => 0,
            };
            let tonic = (base + accidental).rem_euclid(12) as u8;
            let mode = if c[3].to_ascii_lowercase().starts_with("maj") {
                KeyMode::Major
            } else {
                KeyMode::Minor
            };
            m.key_candidates
                .retain(|k| k.tonic != tonic || k.mode != mode);
            m.key_candidates.insert(
                0,
                KeyCandidate {
                    tonic,
                    mode,
                    correlation: 1.0,
                    source: "filename".into(),
                },
            );
            m.key_basis = "filename".into();
            break;
        }
    }
    if m.sample_kind.value == SampleKind::Unknown {
        for component in &components {
            let tokens = component
                .split(|c: char| !c.is_ascii_alphanumeric())
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase)
                .collect::<Vec<_>>();
            let one = tokens.iter().any(|s| {
                matches!(
                    s.as_str(),
                    "oneshot" | "oneshots" | "hit" | "hits" | "shot" | "shots"
                )
            }) || tokens
                .windows(2)
                .any(|w| w[0] == "one" && matches!(w[1].as_str(), "shot" | "shots"));
            let is_loop = tokens
                .iter()
                .any(|s| matches!(s.as_str(), "loop" | "loops"));
            if one || is_loop {
                m.sample_kind = KindEstimate {
                    value: if one {
                        SampleKind::Oneshot
                    } else {
                        SampleKind::Loop
                    },
                    basis: "filename".into(),
                    confidence: "tentative".into(),
                };
                break;
            }
        }
    }
}

/// Analyzes a bounded prefix; regular attacks suggest a loop, not seamless boundaries.
pub fn analyze(samples: &[f32], channels: u16, rate: u32, truncated: bool) -> MusicalMetadata {
    let mut m = MusicalMetadata::unknown("insufficient_evidence");
    if channels == 0 || rate == 0 {
        return m;
    }
    // Same bounds as the caller's decoder, also enforced for direct callers.
    let frames = (samples.len() / channels as usize)
        .min(rate as usize * 60)
        .min(16 * 1024 * 1024 / channels as usize);
    if samples[..frames * channels as usize]
        .iter()
        .any(|x| !x.is_finite())
    {
        return m;
    }
    m.analyzed_seconds = frames as f64 / rate as f64;
    m.truncated = truncated || frames < samples.len() / channels as usize;
    if m.analyzed_seconds < 0.15 {
        return m;
    }
    // RMS rather than channel summing preserves anti-phase stereo attacks.
    let hop = (rate as usize / 100).max(1);
    let envelope = samples[..frames * channels as usize]
        .chunks(hop * channels as usize)
        .map(|c| (c.iter().map(|x| (*x as f64).powi(2)).sum::<f64>() / c.len() as f64).sqrt())
        .collect::<Vec<_>>();
    let peak = envelope.iter().copied().fold(0.0, f64::max);
    if peak < 1e-5 {
        m.sample_kind.basis = "silence".into();
        m.key_basis = "silence".into();
        return m;
    }
    let mut onsets = vec![];
    for i in 0..envelope.len() {
        let previous = if i == 0 { 0.0 } else { envelope[i - 1] };
        if envelope[i] - previous > peak * 0.2 && onsets.last().is_none_or(|last| i - last >= 8) {
            onsets.push(i);
        }
    }
    if onsets.len() >= 4 {
        let mut intervals = onsets
            .windows(2)
            .map(|w| (w[1] - w[0]) as f64)
            .collect::<Vec<_>>();
        intervals.sort_by(f64::total_cmp);
        let period = intervals[intervals.len() / 2];
        let periodicity = intervals
            .iter()
            .filter(|x| (**x - period).abs() <= period * 0.08)
            .count() as f64
            / intervals.len() as f64;
        let bpm = 60.0 * rate as f64 / (period * hop as f64);
        if periodicity >= 0.8 && (40.0..=300.0).contains(&bpm) {
            for (factor, relation) in [
                (1.0, "onset_interval"),
                (0.5, "half_time"),
                (2.0, "double_time"),
            ] {
                let bpm = bpm * factor;
                if (40.0..=300.0).contains(&bpm) {
                    m.tempo_candidates.push(TempoCandidate {
                        bpm,
                        relation: relation.into(),
                        periodicity,
                        source: "estimated".into(),
                    });
                }
            }
            if !m.truncated {
                m.sample_kind = KindEstimate {
                    value: SampleKind::Loop,
                    basis: "repeated_regular_onsets_not_loop_boundary_proof".into(),
                    confidence: "tentative".into(),
                };
            }
        }
    }
    if onsets.len() == 1
        && m.analyzed_seconds <= 3.0
        && !m.truncated
        && envelope.last().is_some_and(|x| *x < peak * 0.05)
    {
        m.sample_kind = KindEstimate {
            value: SampleKind::Oneshot,
            basis: "single_attack_decaying_tail".into(),
            confidence: "tentative".into(),
        };
    }
    m.key_candidates = chroma_keys(&samples[..frames * channels as usize], channels, rate);
    m.key_basis = if m.key_candidates.is_empty() {
        "no_stable_tonal_evidence"
    } else {
        "windowed_chroma_krumhansl_profiles_ambiguous"
    }
    .into();
    m
}

// Goertzel note-band chroma at C3..B5, Hann windows. At most 96 windows
// and 8192 samples/window; averaging decimation bounds cost at high rates.
fn chroma_keys(samples: &[f32], channels: u16, rate: u32) -> Vec<KeyCandidate> {
    let stride = (rate as usize / 11025).max(1);
    let effective_rate = rate as f64 / stride as f64;
    let mono = samples
        .chunks(channels as usize * stride)
        .map(|chunk| {
            chunk
                .chunks(channels as usize)
                .map(|frame| frame[0] as f64)
                .sum::<f64>()
                / chunk.chunks(channels as usize).len() as f64
        })
        .collect::<Vec<_>>();
    let n = 8192;
    if mono.len() < n {
        return vec![];
    }
    let windows = ((mono.len() - n) / (n / 2) + 1).min(96);
    let mut chroma = [0.0; 12];
    let mut energy = 0.0;
    for w in 0..windows {
        let start = if windows == 1 {
            0
        } else {
            w * (mono.len() - n) / (windows - 1)
        };
        let frame = mono[start..start + n]
            .iter()
            .enumerate()
            .map(|(i, x)| {
                x * (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / (n - 1) as f64).cos())
            })
            .collect::<Vec<_>>();
        energy += frame.iter().map(|x| x * x).sum::<f64>() * n as f64;
        for midi in 48..84 {
            let frequency = 440.0 * 2.0_f64.powf((midi as f64 - 69.0) / 12.0);
            let coefficient = 2.0 * (std::f64::consts::TAU * frequency / effective_rate).cos();
            let (mut a, mut b) = (0.0, 0.0);
            for x in &frame {
                let next = x + coefficient * a - b;
                b = a;
                a = next;
            }
            chroma[midi % 12] += (a * a + b * b - coefficient * a * b).max(0.0);
        }
    }
    // Broadband/transient noise has little coherent energy at note centers.
    if energy < 1e-12 || chroma.iter().sum::<f64>() / energy < 0.10 {
        return vec![];
    }
    let strongest = chroma.iter().copied().fold(0.0, f64::max);
    if chroma.iter().filter(|x| **x >= strongest * 0.15).count() < 3 {
        return vec![];
    }
    let major = [
        6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
    ];
    let minor = [
        6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
    ];
    let mean = chroma.iter().sum::<f64>() / 12.0;
    let mut keys = vec![];
    for (mode, profile) in [(KeyMode::Major, major), (KeyMode::Minor, minor)] {
        let pm = profile.iter().sum::<f64>() / 12.0;
        for tonic in 0..12 {
            let (mut dot, mut aa, mut bb) = (0.0, 0.0, 0.0);
            for i in 0..12 {
                let a = chroma[i] - mean;
                let b = profile[(i + 12 - tonic) % 12] - pm;
                dot += a * b;
                aa += a * a;
                bb += b * b;
            }
            let correlation = dot / (aa * bb).sqrt().max(1e-12);
            if correlation >= 0.5 {
                keys.push(KeyCandidate {
                    tonic: tonic as u8,
                    mode,
                    correlation,
                    source: "estimated".into(),
                });
            }
        }
    }
    keys.sort_by(|a, b| b.correlation.total_cmp(&a.correlation));
    keys.truncate(3);
    keys
}

#[path = "sample_acoustic.rs"]
pub(crate) mod acoustic;

/// Candidate-wise constraints; BPM and key exclude unknown metadata.
#[derive(Clone, Debug, Default, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SampleFilters {
    pub(crate) sample_kind: Option<SampleKind>,
    pub(crate) bpm_min: Option<f64>,
    pub(crate) bpm_max: Option<f64>,
    /// Pitch class C=0 .. B=11. Enharmonic spellings share a pitch class.
    pub(crate) key_tonic: Option<u8>,
    pub(crate) key_mode: Option<KeyMode>,
    /// Genre audio_embedding candidate: electronic/hip_hop/rock/jazz/classical/ambient.
    /// `unknown` selects unavailable/insufficient evidence, not a negative fact.
    pub(crate) genre: Option<String>,
    /// Mood audio_embedding candidate: energetic/calm/dark/bright/melancholic/dreamy.
    /// Uncalibrated cosine ranking only; filename/path metadata is separate.
    pub(crate) mood: Option<String>,
}
impl SampleFilters {
    pub(crate) fn validate(&self) -> Result<(), String> {
        if [self.bpm_min, self.bpm_max]
            .into_iter()
            .flatten()
            .any(|x| !x.is_finite() || !(40.0..=300.0).contains(&x))
            || self.bpm_min.zip(self.bpm_max).is_some_and(|(a, b)| a > b)
        {
            return Err("BPM filters require an ordered range within 40..300".into());
        }
        if self.key_tonic.is_some_and(|x| x > 11) {
            return Err("key filters require tonic 0..11 and major/minor".into());
        }
        for (axis, label) in [("genre", &self.genre), ("mood", &self.mood)] {
            if label
                .as_deref()
                .is_some_and(|label| !acoustic::valid_label(axis, label))
            {
                return Err(format!("unknown acoustic candidate {axis} label"));
            }
        }
        Ok(())
    }
    pub(crate) fn matches(&self, metadata: Option<&MusicalMetadata>) -> bool {
        let kind = metadata.map_or(SampleKind::Unknown, |m| m.sample_kind.value);
        if self.sample_kind.is_some_and(|k| k != kind) {
            return false;
        }
        if (self.bpm_min.is_some() || self.bpm_max.is_some())
            && !metadata.is_some_and(|m| {
                m.tempo_candidates.iter().any(|c| {
                    self.bpm_min.is_none_or(|min| c.bpm >= min)
                        && self.bpm_max.is_none_or(|max| c.bpm <= max)
                })
            })
        {
            return false;
        }
        if (self.key_tonic.is_some() || self.key_mode.is_some())
            && !metadata.is_some_and(|m| {
                m.key_candidates.iter().any(|c| {
                    self.key_tonic.is_none_or(|t| c.tonic == t)
                        && self.key_mode.as_ref().is_none_or(|mode| c.mode == *mode)
                })
            })
        {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn filters_exclude_unknown_and_match_alternate_tempos() {
        let m = analyze(&clicks(120.0, 8.0), 1, RATE, false);
        let filter = SampleFilters {
            sample_kind: Some(SampleKind::Loop),
            bpm_min: Some(59.0),
            bpm_max: Some(61.0),
            ..Default::default()
        };
        assert!(filter.matches(Some(&m)));
        assert!(!filter.matches(None));
        assert!(!filter.matches(Some(&MusicalMetadata::unknown("silence"))));
        assert!(SampleFilters::default().matches(None));
    }
    #[test]
    fn filter_validation_rejects_invalid_ranges_and_key() {
        assert!(
            serde_json::from_value::<SampleFilters>(serde_json::json!({"key_mode":"dorian"}))
                .is_err()
        );
        for f in [
            SampleFilters {
                bpm_min: Some(130.0),
                bpm_max: Some(100.0),
                ..Default::default()
            },
            SampleFilters {
                key_tonic: Some(12),
                ..Default::default()
            },
            SampleFilters {
                bpm_min: Some(f64::NAN),
                ..Default::default()
            },
        ] {
            assert!(f.validate().is_err(), "{f:?}");
        }
    }
    #[test]
    fn acoustic_candidate_filter_contract_is_available() {
        let f = serde_json::from_value::<SampleFilters>(
            serde_json::json!({"genre":"jazz", "mood":"unknown"}),
        );
        assert!(
            f.is_ok(),
            "candidate-source genre/mood filters must deserialize: {f:?}"
        );
        assert!(f.unwrap().validate().is_ok());
    }
    #[test]
    fn stated_filename_metadata_is_searchable() {
        let mut m = MusicalMetadata::unknown("test");
        apply_path_metadata(
            &mut m,
            std::path::Path::new("/Piano Loops/01_ASTRO_808_Dm_138bpm.wav"),
        );
        assert_eq!(m.tempo_candidates[0].bpm, 138.0);
        assert_eq!(m.key_candidates[0].tonic, 2);
        assert_eq!(m.key_candidates[0].mode, KeyMode::Minor);
        assert_eq!(m.sample_kind.value, SampleKind::Loop);
    }
    #[test]
    fn path_metadata_variants_and_negative_names() {
        for (name, bpm, tonic, mode) in [
            (
                "Cymatics - Pop Piano 1 - 100 BPM D# Maj.wav",
                100.0,
                3,
                KeyMode::Major,
            ),
            ("bpm138_Ebm.wav", 138.0, 3, KeyMode::Minor),
            ("138_BPM_F#min.wav", 138.0, 6, KeyMode::Minor),
            ("138-bpm_Bb Major.wav", 138.0, 10, KeyMode::Major),
        ] {
            let mut m = MusicalMetadata::unknown("test");
            apply_path_metadata(&mut m, std::path::Path::new(name));
            assert_eq!(m.tempo_candidates[0].bpm, bpm, "{name}");
            assert_eq!(
                (m.key_candidates[0].tonic, m.key_candidates[0].mode),
                (tonic, mode),
                "{name}"
            );
        }
        for name in [
            "Kick 01.wav",
            "Track 2024.wav",
            "Bass E.wav",
            "A Day.wav",
            "Dm7.wav",
        ] {
            let mut m = MusicalMetadata::unknown("test");
            apply_path_metadata(&mut m, std::path::Path::new(name));
            assert!(
                m.key_candidates.is_empty() && m.tempo_candidates.is_empty(),
                "{name}: {m:?}"
            );
        }
    }
    const RATE: u32 = 11025;
    fn clicks(bpm: f64, seconds: f64) -> Vec<f32> {
        let mut x = vec![0.0; (seconds * RATE as f64) as usize];
        for beat in 0..(seconds * bpm / 60.0) as usize {
            let start = ((beat as f64 * 60.0 / bpm + 0.1) * RATE as f64) as usize;
            for i in 0..220 {
                if start + i < x.len() {
                    x[start + i] = ((i as f32 * 1.618).sin()) * (-(i as f32) / 35.0).exp();
                }
            }
        }
        x
    }
    #[test]
    fn single_pitch_does_not_establish_a_key() {
        let x = (0..RATE as usize * 2)
            .map(|i| (std::f64::consts::TAU * 440.0 * i as f64 / RATE as f64).sin() as f32)
            .collect::<Vec<_>>();
        assert!(analyze(&x, 1, RATE, false).key_candidates.is_empty());
    }
    #[test]
    fn tonal_a_minor_and_transposed_major_are_candidates() {
        for (notes, tonic, mode) in [
            ([220.0, 261.6256, 329.6276], 9, KeyMode::Minor),
            ([293.6648, 369.9944, 440.0], 2, KeyMode::Major),
        ] {
            let x = (0..RATE as usize * 2)
                .map(|i| {
                    notes
                        .iter()
                        .map(|f| {
                            (std::f64::consts::TAU * f * i as f64 / RATE as f64).sin() as f32 / 3.0
                        })
                        .sum()
                })
                .collect::<Vec<f32>>();
            let m = analyze(&x, 1, RATE, false);
            assert!(
                m.key_candidates
                    .iter()
                    .any(|c| c.tonic == tonic && c.mode == mode),
                "{m:?}"
            );
        }
    }
    #[test]
    fn broadband_percussion_has_no_key_and_stereo_keeps_tempo() {
        let x = clicks(90.0, 8.0);
        let stereo = x.iter().flat_map(|x| [*x, -*x]).collect::<Vec<_>>();
        let m = analyze(&stereo, 2, RATE, false);
        assert!(m.key_candidates.is_empty());
        assert!(
            m.tempo_candidates
                .iter()
                .any(|c| (c.bpm - 90.0).abs() < 2.0)
        );
        let mut seed = 1u32;
        let noise = (0..RATE as usize * 2)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                (seed as f64 / u32::MAX as f64 * 2.0 - 1.0) as f32
            })
            .collect::<Vec<_>>();
        assert!(analyze(&noise, 1, RATE, false).key_candidates.is_empty());
    }
    #[test]
    fn tonal_c_major_chord_retains_relative_ambiguity() {
        let x = (0..RATE as usize * 3)
            .map(|i| {
                [261.6256, 329.6276, 391.9954]
                    .iter()
                    .map(|f| {
                        (std::f64::consts::TAU * f * i as f64 / RATE as f64).sin() as f32 / 3.0
                    })
                    .sum()
            })
            .collect::<Vec<f32>>();
        let m = analyze(&x, 1, RATE, false);
        assert!(
            m.key_candidates
                .iter()
                .any(|c| c.tonic == 0 && c.mode == KeyMode::Major),
            "{m:?}"
        );
        let filter = SampleFilters {
            key_tonic: Some(0),
            key_mode: Some(KeyMode::Major),
            ..Default::default()
        };
        assert!(filter.matches(Some(&m)));
        assert!(!filter.matches(None));
        assert!(
            !SampleFilters {
                key_tonic: Some(1),
                key_mode: Some(KeyMode::Major),
                ..Default::default()
            }
            .matches(Some(&m))
        );
        assert!(
            m.key_candidates.len() > 1,
            "a chord alone is not a proven key"
        );
        assert!(m.tempo_candidates.is_empty());
        assert_eq!(m.sample_kind.value, SampleKind::Unknown);
    }
    #[test]
    fn single_decaying_attack_is_tentative_oneshot() {
        let m = analyze(&clicks(60.0, 1.0), 1, RATE, false);
        assert_eq!(m.sample_kind.value, SampleKind::Oneshot);
        assert_eq!(m.sample_kind.confidence, "tentative");
        assert!(m.tempo_candidates.is_empty());
    }
    #[test]
    fn silence_short_and_truncated_do_not_assert_kind_or_key() {
        for x in [vec![], vec![0.0; RATE as usize], vec![0.3; 50]] {
            let m = analyze(&x, 1, RATE, false);
            assert_eq!(m.sample_kind.value, SampleKind::Unknown);
            assert!(m.key_candidates.is_empty());
            assert!(m.tempo_candidates.is_empty());
        }
        let m = analyze(&clicks(120.0, 8.0), 1, RATE, true);
        assert!(m.truncated);
        assert_eq!(m.sample_kind.value, SampleKind::Unknown);
        assert!(!m.tempo_candidates.is_empty());
    }
    #[test]
    fn rhythm_120_retains_half_double_ambiguity() {
        let m = analyze(&clicks(120.0, 8.0), 1, RATE, false);
        assert_eq!(m.sample_kind.value, SampleKind::Loop);
        for bpm in [60.0, 120.0, 240.0] {
            assert!(
                m.tempo_candidates.iter().any(|c| (c.bpm - bpm).abs() < 2.0),
                "missing {bpm}: {m:?}"
            );
        }
        assert!(
            m.key_candidates.is_empty(),
            "percussion must not claim a key: {m:?}"
        );
    }

    #[test]
    fn registered_folder_names_do_not_label_every_file() {
        let root = std::path::PathBuf::from("/zz-test-library/Other Loops 120 BPM");
        set_library_roots([root.clone()]);
        let mut plain = MusicalMetadata::unknown("none");
        apply_path_metadata(&mut plain, &root.join("Pack/Kick 01.wav"));
        let mut nested = MusicalMetadata::unknown("none");
        apply_path_metadata(&mut nested, &root.join("Pack/Drum Loops/Kick 01.wav"));
        set_library_roots(Vec::new());
        assert_eq!(plain.sample_kind.value, SampleKind::Unknown);
        assert!(plain.tempo_candidates.is_empty());
        assert_eq!(nested.sample_kind.value, SampleKind::Loop);
    }
}
