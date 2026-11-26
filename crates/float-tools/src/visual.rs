//! Bounded, headless visualizations from a single committed offline snapshot.

use super::{
    AnalysisTarget, SampleRange, ToolApi, ToolError, ToolErrorCode, ToolResult,
    map_service_thread_error, not_found, project_end_sample, project_length_for_clip, range_error,
};
use float_core::{BeatTick, Project, SampleTime, TrackId, TrackKind};
use image::{ImageEncoder, Rgb, RgbImage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const WIDTH: u32 = 960;
const LANE_HEIGHT: u32 = 56;
const MAX_LANES: usize = 12;
const MAX_SECONDS: u64 = 30;
const SPEC_WIDTH: u32 = 480;
const SPEC_HEIGHT: u32 = 240;
const FFT: usize = 4096;
const FLOOR_DB: f64 = -80.0;
const BACKGROUND: Rgb<u8> = Rgb([17, 22, 34]);
const BAR: Rgb<u8> = Rgb([50, 59, 77]);
const MARKER: Rgb<u8> = Rgb([192, 136, 60]);
const BOUNDARY: Rgb<u8> = Rgb([103, 112, 140]);
const WAVE: Rgb<u8> = Rgb([88, 220, 204]);

/// The visualization to derive from the offline render.
#[derive(Clone, Copy, Debug, Deserialize, JsonSchema, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VisualKind {
    /// Vertically aligned min/max waveform lanes for isolated tracks.
    Stems,
    /// Time/frequency spectrum of the mix or a selected track.
    Spectrogram,
}

/// Binary image with a MIME type; not part of tool observation text.
#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct VisualImage {
    /// Image MIME type.
    pub mime_type: String,
    /// Encoded image bytes.
    pub bytes: Vec<u8>,
}

impl std::fmt::Debug for VisualImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VisualImage")
            .field("mime_type", &self.mime_type)
            .field("byte_count", &self.bytes.len())
            .finish()
    }
}

/// A visualization plus the numeric and textual legend for the same render.
#[derive(Serialize)]
pub struct VisualResult {
    /// Revision, requested and actual ranges, render scopes, fidelity and numeric measurements.
    pub summary: Value,
    /// Rendered PNG.
    pub image: VisualImage,
}

impl ToolApi {
    /// Render aligned stem waveforms or a spectrogram without changing the project.
    pub fn render_visual(
        &self,
        kind: VisualKind,
        track_id: Option<TrackId>,
        range: Option<SampleRange>,
    ) -> ToolResult<VisualResult> {
        let (snapshot, renderer) = self
            .service
            .offline_snapshot()
            .map_err(map_service_thread_error)?;
        let project = snapshot.project();
        let track = track_id
            .map(|id| {
                project
                    .track(id)
                    .ok_or_else(|| not_found("track", json!(id)))
            })
            .transpose()?;
        let source_track = |kind| matches!(kind, TrackKind::Audio | TrackKind::Midi);
        if matches!(kind, VisualKind::Stems) && track.is_some_and(|t| !source_track(t.kind())) {
            return Err(range_error("Stems require an audio or MIDI track."));
        }
        let sample_rate = project.meta().sample_rate();
        let end = project_end_sample(project).min(i64::MAX as u64);
        let requested = range.unwrap_or_else(|| {
            let tempo = project.meta().tempo_map();
            track
                .filter(|t| source_track(t.kind()))
                .and_then(|track| {
                    track
                        .clips()
                        .iter()
                        .map(|clip| {
                            let start_sample =
                                clip.placement.resolve_to_sample(tempo).get().max(0) as u64;
                            SampleRange {
                                start_sample,
                                end_sample: start_sample
                                    .saturating_add(project_length_for_clip(project, clip))
                                    .min(end),
                            }
                        })
                        .reduce(|a, b| SampleRange {
                            start_sample: a.start_sample.min(b.start_sample),
                            end_sample: a.end_sample.max(b.end_sample),
                        })
                })
                .unwrap_or(SampleRange {
                    start_sample: 0,
                    end_sample: end,
                })
        });
        let explicit_mix_range =
            matches!(kind, VisualKind::Spectrogram) && track_id.is_none() && range.is_some();
        if requested.start_sample >= requested.end_sample || requested.end_sample > i64::MAX as u64
        {
            return Err(range_error(
                "`range` must be a nonempty interval of valid sample frames.",
            ));
        }
        if !explicit_mix_range && requested.end_sample > end {
            return Err(range_error(format!(
                "`range` must lie inside the project (end sample {end})."
            )));
        }
        let range = SampleRange {
            start_sample: requested.start_sample,
            end_sample: requested
                .end_sample
                .min(requested.start_sample.saturating_add(
                    (MAX_SECONDS * u64::from(sample_rate)).min(super::MAX_TOOL_RENDER_FRAMES),
                )),
        };
        let sample_count = range.end_sample - range.start_sample;
        let targets: Vec<_> = match (kind, track_id) {
            (_, Some(track_id)) => vec![AnalysisTarget::Track { track_id }],
            (VisualKind::Spectrogram, None) => vec![AnalysisTarget::Range { range }],
            (VisualKind::Stems, None) => project
                .tracks()
                .iter()
                .filter(|t| source_track(t.kind()))
                .map(|t| AnalysisTarget::Track { track_id: t.id() })
                .collect(),
        };
        if targets.is_empty() {
            return Err(range_error(
                "There are no audio or MIDI tracks to visualize.",
            ));
        }
        let shown_lanes = targets.len().min(MAX_LANES);
        let (width_cap, height) = match kind {
            VisualKind::Stems => (WIDTH, shown_lanes as u32 * LANE_HEIGHT),
            VisualKind::Spectrogram => (SPEC_WIDTH, SPEC_HEIGHT),
        };
        let width = u64::from(width_cap).min(sample_count) as u32;
        let mut png = RgbImage::from_pixel(width, height, BACKGROUND);
        let (markers, marker_labels_omitted) =
            timeline(&mut png, project, range, matches!(kind, VisualKind::Stems));
        let mut lanes = Vec::with_capacity(shown_lanes);
        for (index, &target) in targets.iter().take(shown_lanes).enumerate() {
            let (render, _, scope, fidelity) =
                self.render_analysis_target(&snapshot, target, range, Some(&renderer))?;
            let top = index as u32 * LANE_HEIGHT;
            let name = match target {
                AnalysisTarget::Track { track_id } => project.track(track_id).map(|t| {
                    if matches!(kind, VisualKind::Stems) {
                        for clip in t.clips() {
                            let start = clip
                                .placement
                                .resolve_to_sample(project.meta().tempo_map())
                                .get()
                                .max(0) as u64;
                            for boundary in [
                                start,
                                start.saturating_add(project_length_for_clip(project, clip)),
                            ] {
                                if let Some(x) = x_at(range, boundary, width) {
                                    vertical(&mut png, x, top, top + LANE_HEIGHT, BOUNDARY);
                                }
                            }
                        }
                    }
                    t.name().chars().take(96).collect::<String>()
                }),
                _ => None,
            };
            let (peak, rms) = levels(&render.samples);
            match kind {
                VisualKind::Stems => waveform(&mut png, top, &render.samples),
                VisualKind::Spectrogram => {
                    spectrogram(&mut png, &render.samples, render.sample_rate)
                }
            }
            lanes.push(
                json!({"target":target,"name":name,"render_scope":scope,"fidelity":fidelity,
                "peak_linear":peak,"rms_linear":rms,"top_pixel":top}),
            );
        }
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(png.as_raw(), width, height, image::ExtendedColorType::Rgb8)
            .map_err(|_| {
                ToolError::new(
                    ToolErrorCode::Internal,
                    "Could not encode the visualization.",
                )
            })?;
        let scale = match kind {
            VisualKind::Stems => {
                json!({"amplitude_full_scale":1.0,"lane_height_pixels":LANE_HEIGHT,
                "legend":"Top to bottom: lanes in order. Gray = bar lines; amber = section markers; light gray = clip boundaries; mint = min/max across both channels."})
            }
            VisualKind::Spectrogram => {
                json!({"frequency_axis":"logarithmic","bottom_hz":frequency_bounds(sample_rate).0,
                "top_hz":frequency_bounds(sample_rate).1,"floor_dbfs":FLOOR_DB,"ceiling_dbfs":0,
                "fft_frames":FFT,"legend":"Brighter pixels are stronger; frequencies increase from bottom to top."})
            }
        };
        Ok(VisualResult {
            summary: json!({"kind":kind,"revision":snapshot.revision().get(),"range":range,
                "requested_range":requested,"target":{"track_id":track_id,"scope":match (kind,track_id) {
                    (_,Some(_))=>"track", (VisualKind::Stems,None)=>"source_tracks", _=>"project_mix",
                }},"lanes":lanes,"markers":markers,
                "limits":{"range_truncated":range!=requested,"omitted_lanes":targets.len()-shown_lanes,
                    "marker_labels_omitted":marker_labels_omitted,"width_limited":sample_count>u64::from(width_cap)},
                "scale":scale,"sample_rate":sample_rate,"width":width,"height":height,
                "samples_per_pixel":sample_count as f64 / f64::from(width)}),
            image: VisualImage {
                mime_type: "image/png".into(),
                bytes,
            },
        })
    }
}

fn x_at(range: SampleRange, sample: u64, width: u32) -> Option<u32> {
    (range.start_sample..range.end_sample)
        .contains(&sample)
        .then(|| {
            ((sample - range.start_sample) * u64::from(width)
                / (range.end_sample - range.start_sample)) as u32
        })
}

fn vertical(img: &mut RgbImage, x: u32, y0: u32, y1: u32, color: Rgb<u8>) {
    for y in y0..y1 {
        img.put_pixel(x, y, color);
    }
}

fn timeline(
    img: &mut RgbImage,
    project: &Project,
    range: SampleRange,
    draw: bool,
) -> (Vec<Value>, usize) {
    let (width, height) = img.dimensions();
    let tempo = project.meta().tempo_map();
    if draw {
        let meter = project.meta().meter_map();
        let mut tick = tempo
            .sample_to_beat(SampleTime::new(range.start_sample as i64).expect("project sample"));
        loop {
            let line = meter.grid_line_at_or_after(tick);
            let sample = tempo.beat_to_sample(line.position()).get().max(0) as u64;
            if line.position() < tick || sample >= range.end_sample {
                break;
            }
            if line.is_bar()
                && let Some(x) = x_at(range, sample, width)
            {
                vertical(img, x, 0, height, BAR);
            }
            let Some(next) = line
                .position()
                .get()
                .checked_add(1)
                .and_then(|n| BeatTick::new(n).ok())
            else {
                break;
            };
            tick = next;
        }
    }
    let mut markers = Vec::new();
    let mut marker_labels_omitted = 0;
    for marker in project.markers() {
        let sample = marker.position.resolve_to_sample(tempo).get().max(0) as u64;
        if let Some(x) = x_at(range, sample, width) {
            if draw {
                vertical(img, x, 0, height, MARKER);
            }
            if markers.len() < 64 {
                markers.push(json!({"name":marker.name.chars().take(96).collect::<String>(),"sample":sample,"x_pixel":x}));
            } else {
                marker_labels_omitted += 1;
            }
        }
    }
    (markers, marker_labels_omitted)
}

fn levels(pcm: &[f32]) -> (f32, f64) {
    let (peak, squares) = pcm
        .iter()
        .filter(|v| v.is_finite())
        .fold((0.0_f32, 0.0), |(peak, squares), &v| {
            (peak.max(v.abs()), squares + f64::from(v).powi(2))
        });
    (peak, (squares / pcm.len().max(1) as f64).sqrt())
}

fn waveform(img: &mut RgbImage, top: u32, pcm: &[f32]) {
    let center = top + LANE_HEIGHT / 2;
    let frames = pcm.len() / 2;
    let width = img.width() as usize;
    for x in 0..width {
        let span = &pcm[(x * frames / width) * 2..((x + 1) * frames / width) * 2];
        let (lo, hi) = span
            .iter()
            .copied()
            .filter(|v| v.is_finite())
            .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), v| {
                (lo.min(v), hi.max(v))
            });
        let y = |v: f32| {
            (center as i32 - (v.clamp(-1.0, 1.0) * (LANE_HEIGHT / 2 - 3) as f32).round() as i32)
                as u32
        };
        if lo <= hi {
            vertical(img, x as u32, y(hi), y(lo) + 1, WAVE);
        } else {
            img.put_pixel(x as u32, center, WAVE);
        }
    }
}

fn frequency_bounds(rate: u32) -> (f64, f64) {
    (20.0, (f64::from(rate) / 2.0).min(20_000.0))
}

fn spectrogram(img: &mut RgbImage, pcm: &[f32], rate: u32) {
    let (width, height) = img.dimensions();
    let frames = pcm.as_chunks::<2>().0;
    let window: Vec<_> = (0..FFT)
        .map(|i| 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / FFT as f64).cos())
        .collect();
    let gain = 2.0 / window.iter().sum::<f64>();
    let (low, high) = frequency_bounds(rate);
    let bin = |row: f64| {
        low * (high / low).powf(1.0 - row / f64::from(height - 1)) * FFT as f64 / f64::from(rate)
    };
    let rows: Vec<_> = (0..height)
        .map(|y| {
            let y = f64::from(y);
            let left = bin(y + 0.5).ceil() as usize;
            let right = (bin(y - 0.5).floor() as usize).min(FFT / 2);
            (left, right, bin(y).min((FFT / 2 - 1) as f64))
        })
        .collect();
    let mut fft = vec![(0.0, 0.0); FFT];
    let mut power = vec![0.0_f64; FFT / 2 + 1];
    for x in 0..width {
        let center = ((2 * x as usize + 1) * frames.len() / (2 * width as usize)) as isize;
        power.fill(0.0);
        for channel in 0..2 {
            for (i, value) in fft.iter_mut().enumerate() {
                let sample = frames
                    .get((center + i as isize - FFT as isize / 2) as usize)
                    .map(|f| f[channel])
                    .filter(|v| v.is_finite())
                    .unwrap_or(0.0);
                *value = (f64::from(sample) * window[i], 0.0);
            }
            float_dsp::fft_radix2(&mut fft);
            for (p, &(re, im)) in power.iter_mut().zip(&fft) {
                *p += (re * re + im * im) * gain * gain * 0.5;
            }
        }
        for (y, &(left, right, mid)) in rows.iter().enumerate() {
            let p = if left <= right {
                power[left..=right].iter().copied().fold(0.0_f64, f64::max)
            } else {
                let i = mid as usize;
                power[i] + (power[i + 1] - power[i]) * mid.fract()
            };
            let t = ((10.0 * p.log10() - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
            img.put_pixel(
                x,
                y as u32,
                Rgb([
                    (255.0 * t.powi(2)) as u8,
                    (218.0 * t) as u8,
                    (30.0 + 167.0 * t) as u8,
                ]),
            );
        }
    }
}
