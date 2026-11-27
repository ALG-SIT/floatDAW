//! Bounded, headless visualizations from a single committed offline snapshot.

use super::{
    AnalysisTarget, SampleRange, ToolApi, ToolError, ToolErrorCode, ToolResult,
    map_service_thread_error, not_found, project_end_sample, project_length_for_clip, range_error,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use float_core::{BeatTick, Project, SampleTime, TrackId, TrackKind};
use image::{ImageEncoder, Rgb, RgbImage};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

const WIDTH: u32 = 960;
const LANE_HEIGHT: u32 = 56;
const HEADER: u32 = 16;
const MAX_LANES: usize = 12;
// Cap both aggregate DSP work and the one stereo PCM allocation held at a time.
const MAX_LANE_FRAMES: u64 = 24_000_000;
const MAX_FRAME_LANES: u64 = 210_000_000;
const PREROLL_SECONDS: u64 = 2;
const SPEC_WIDTH: u32 = 960;
const SPEC_HEIGHT: u32 = 480;
const FFT: usize = 8192;
const FLOOR_DB: f64 = -80.0;
const CEILING_DB: f64 = 6.0;
const LABEL: Rgb<u8> = Rgb([236, 240, 247]);
const REGION: Rgb<u8> = Rgb([26, 40, 52]);
const REGION_ALT: Rgb<u8> = Rgb([32, 49, 64]);
const FREQUENCY_TICKS: [u32; 3] = [100, 1000, 10000];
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
    /// Encoded image bytes, serialized as a standard Base64 `data` string.
    #[serde(rename = "data", with = "base64_bytes")]
    pub bytes: Vec<u8>,
}

mod base64_bytes {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub(super) fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&STANDARD.encode(bytes))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<u8>, D::Error> {
        let data = String::deserialize(deserializer)?;
        STANDARD
            .decode(data)
            .map_err(|_| serde::de::Error::custom("Invalid Base64 visualization"))
    }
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
        self.render_visual_with_cancellation(kind, track_id, range, Arc::default())
    }

    pub(crate) fn render_visual_with_cancellation(
        &self,
        kind: VisualKind,
        track_id: Option<TrackId>,
        range: Option<SampleRange>,
        cancelled: Arc<AtomicBool>,
    ) -> ToolResult<VisualResult> {
        let check = || check_cancelled(&cancelled);
        check()?;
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
        let requested = range.unwrap_or(SampleRange {
            start_sample: 0,
            end_sample: end,
        });
        if requested.start_sample >= requested.end_sample || requested.end_sample > i64::MAX as u64
        {
            return Err(range_error(
                "`range` must be a nonempty interval of valid sample frames.",
            ));
        }
        if requested.end_sample > end {
            return Err(range_error(format!(
                "`range` must lie inside the project (end sample {end})."
            )));
        }
        let targets: Vec<_> = match (kind, track_id) {
            (_, Some(track_id)) => vec![AnalysisTarget::Track { track_id }],
            (VisualKind::Spectrogram, None) => vec![AnalysisTarget::Range { range: requested }],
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
        let (range, processing_start, shown_lanes) =
            plan_render(requested, sample_rate, targets.len());
        let processing_frames = range.end_sample - processing_start;
        let targets_shown = targets
            .iter()
            .take(shown_lanes)
            .map(|target| match *target {
                AnalysisTarget::Range { .. } => AnalysisTarget::Range { range },
                _ => *target,
            })
            .collect::<Vec<_>>();
        let renderer = renderer
            .with_preroll_start(processing_start)
            .with_cancellation(Arc::clone(&cancelled));
        let sample_count = range.end_sample - range.start_sample;
        let (width_cap, height) = match kind {
            VisualKind::Stems => (WIDTH, HEADER + shown_lanes as u32 * LANE_HEIGHT),
            VisualKind::Spectrogram => (SPEC_WIDTH, SPEC_HEIGHT),
        };
        let width = u64::from(width_cap).min(sample_count) as u32;
        let mut png = RgbImage::from_pixel(width, height, BACKGROUND);
        let stems = matches!(kind, VisualKind::Stems);
        let timeline_before = stems.then(|| timeline(&mut png, project, range, false));
        let render_lane = |index, &target: &AnalysisTarget| {
            check()?;
            let stripe_y = if stems {
                HEADER + index as u32 * LANE_HEIGHT
            } else {
                0
            };
            let stripe_height = if stems { LANE_HEIGHT } else { height };
            let mut stripe =
                image::imageops::crop_imm(&png, 0, stripe_y, width, stripe_height).to_image();
            let render =
                self.render_analysis_target(&snapshot, target, range, Some(&renderer), stems);
            check()?;
            let (render, _, scope, mut fidelity) = render?;
            if processing_start > 0 {
                let warning = super::PreviewWarning {
                    code: "bounded_preroll".into(),
                    instance_id: None,
                };
                match &mut fidelity {
                    super::PreviewFidelity::Full => {
                        fidelity = super::PreviewFidelity::Degraded {
                            warnings: vec![warning],
                        }
                    }
                    super::PreviewFidelity::Degraded { warnings } => warnings.push(warning),
                    super::PreviewFidelity::Failed { .. } => {}
                }
            }
            let top = if stems {
                HEADER + index as u32 * LANE_HEIGHT
            } else {
                HEADER
            };
            let number = index + 1;
            let name = match target {
                AnalysisTarget::Track { track_id } => project.track(track_id).map(|t| {
                    if matches!(kind, VisualKind::Stems) {
                        draw_regions(&mut stripe, project, t, range, 0);
                    }
                    t.name().chars().take(96).collect::<String>()
                }),
                _ => None,
            };
            let (peak, rms) = match kind {
                VisualKind::Stems => {
                    let result = waveform(&mut stripe, 0, &render.samples, &cancelled)?;
                    let prefix: String = name
                        .as_deref()
                        .unwrap_or_default()
                        .chars()
                        .take(8)
                        .collect();
                    label(&mut stripe, 3, 3, &format!("{number} {prefix}"));
                    result
                }
                VisualKind::Spectrogram => {
                    spectrogram(&mut stripe, &render.samples, render.sample_rate, &cancelled)?;
                    levels(&render.samples, &cancelled)?
                }
            };
            let summary = json!({"target":target,"name":name,"render_scope":scope,"fidelity":fidelity,
                "number":number,"peak_linear":peak,"rms_linear":rms,"top_pixel":top});
            Ok::<_, ToolError>((stripe_y, stripe, summary))
        };
        // Use the same two-worker bound as bulk analysis. Each independent job
        // drops its PCM before returning its small pixel stripe to the collector.
        let (rendered, peak_concurrent_lanes) = if targets_shown.len() == 1 {
            (vec![render_lane(0, &targets_shown[0])?], 1)
        } else {
            use float_engine::offline_batch::{self, BatchError};
            offline_batch::ordered_map(
                &targets_shown,
                offline_batch::worker_limit(shown_lanes),
                &cancelled,
                render_lane,
            )
            .map_err(|error| match error {
                BatchError::Failed(error) => error,
                BatchError::Cancelled => cancelled_error(),
                BatchError::WorkerUnavailable => ToolError::new(
                    ToolErrorCode::Internal,
                    "Offline visualization worker unavailable.",
                ),
            })?
        };
        check()?;
        let mut lanes = Vec::with_capacity(shown_lanes);
        for (y, stripe, summary) in rendered {
            image::imageops::replace(&mut png, &stripe, 0, i64::from(y));
            lanes.push(summary);
        }
        let Timeline {
            markers,
            marker_labels_omitted,
            bars,
            start_bar,
        } = timeline_before.unwrap_or_else(|| timeline(&mut png, project, range, true));
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(png.as_raw(), width, height, image::ExtendedColorType::Rgb8)
            .map_err(|_| {
                ToolError::new(
                    ToolErrorCode::Internal,
                    "Could not encode the visualization.",
                )
            })?;
        check()?;
        let scale = match kind {
            VisualKind::Stems => {
                json!({"amplitude_full_scale":1.0,"lane_height_pixels":LANE_HEIGHT,
                "legend":"Lane numbers map to full track names in lanes. Gray = bars; amber = section markers; short bold edges and shaded spans = regions; mint = min/max across both channels."})
            }
            VisualKind::Spectrogram => {
                json!({"frequency_axis":"logarithmic","bottom_hz":frequency_bounds(sample_rate).0,
                "top_hz":frequency_bounds(sample_rate).1,"floor_dbfs":FLOOR_DB,"ceiling_dbfs":CEILING_DB,
                "color_map":"magma", "frequency_ticks_hz":FREQUENCY_TICKS.into_iter().filter(|&hz| f64::from(hz) <= frequency_bounds(sample_rate).1).collect::<Vec<_>>(),
                "fft_frames":FFT,"legend":"Brighter pixels are stronger; frequencies increase from bottom to top. Gray overlays: bars and labelled frequencies."})
            }
        };
        Ok(VisualResult {
            summary: json!({"kind":kind,"revision":snapshot.revision().get(),"range":range,
                "requested_range":requested,"processing_start_sample":processing_start,"target":{"track_id":track_id,"scope":match (kind,track_id) {
                    (_,Some(_))=>"track", (VisualKind::Stems,None)=>"source_tracks", _=>"project_mix",
                }},"lanes":lanes,"markers":markers,"bars":bars,"start_bar":start_bar,
                "limits":{"range_truncated":range!=requested,"omitted_lanes":targets.len()-shown_lanes,
                    "omitted_track_ids":targets.iter().skip(shown_lanes).filter_map(|target| match target {
                        AnalysisTarget::Track { track_id } => Some(track_id), _ => None,
                    }).collect::<Vec<_>>(),
                    "processed_frame_lanes":processing_frames * shown_lanes as u64,
                    "peak_concurrent_lanes":peak_concurrent_lanes,
                    "max_frame_lanes":MAX_FRAME_LANES,"max_lane_frames":MAX_LANE_FRAMES,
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

/// `project` has already been soloed by the shared analysis path. Only drop
/// unrelated sources that cannot contribute signal or change master PDC.
pub(super) fn compact_isolated_source(project: &mut Project, selected: TrackId) {
    if !project.mixer().sends().is_empty() || !project.track_groups().is_empty() {
        return;
    }
    let retained =
        |track: &float_core::Track| track.id() == selected || track.kind() == TrackKind::Master;
    if project
        .tracks()
        .iter()
        .filter(|track| !retained(track))
        .all(|track| {
            matches!(track.kind(), TrackKind::Audio | TrackKind::Midi)
                && !track.solo()
                && track.chain().is_empty()
        })
    {
        project.tracks_mut().retain(retained);
    }
}

fn cancelled_error() -> ToolError {
    ToolError::new(ToolErrorCode::Internal, "Visualization cancelled.")
}

fn check_cancelled(cancelled: &AtomicBool) -> ToolResult<()> {
    if cancelled.load(Ordering::Acquire) {
        return Err(cancelled_error());
    }
    Ok(())
}

fn plan_render(
    requested: SampleRange,
    sample_rate: u32,
    lanes: usize,
) -> (SampleRange, u64, usize) {
    let preroll = (PREROLL_SECONDS * u64::from(sample_rate)).min(MAX_LANE_FRAMES - 1);
    let processing_start = requested.start_sample.saturating_sub(preroll);
    let range = SampleRange {
        start_sample: requested.start_sample,
        end_sample: requested.end_sample.min(processing_start + MAX_LANE_FRAMES),
    };
    let processing_frames = range.end_sample - processing_start;
    // Prefer retaining the whole horizontal span to keeping every lane, so an
    // arrangement overview does not silently turn into an intro-only render.
    let shown = lanes
        .min(MAX_LANES)
        .min((MAX_FRAME_LANES / processing_frames) as usize);
    (range, processing_start, shown)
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

struct Timeline {
    markers: Vec<Value>,
    marker_labels_omitted: usize,
    bars: Vec<Value>,
    start_bar: u64,
}

fn timeline(img: &mut RgbImage, project: &Project, range: SampleRange, overlay: bool) -> Timeline {
    let (width, height) = img.dimensions();
    let tempo = project.meta().tempo_map();
    let beat_at = |sample| {
        tempo
            .sample_to_beat(SampleTime::new(sample as i64).expect("project sample"))
            .get()
    };
    let first_tick = beat_at(range.start_sample);
    let last_tick = beat_at(range.end_sample);
    let segments = project.meta().meter_map().segments();
    let mut segment_bar = 1u64;
    let mut start_bar = 1;
    let mut label_end = 0;
    let mut bars = Vec::new();
    let line = |img: &mut RgbImage, x, color| {
        if overlay {
            for y in HEADER..height {
                blend(img, x, y, color);
            }
        } else {
            vertical(img, x, HEADER, height, color);
        }
    };
    for (index, segment) in segments.iter().enumerate() {
        let anchor = segment.start_beat().get();
        if anchor > last_tick {
            break;
        }
        let meter = segment.time_signature();
        let ticks = float_core::TICKS_PER_QUARTER * 4 / i64::from(meter.denominator())
            * i64::from(meter.numerator());
        let next_anchor = segments
            .get(index + 1)
            .map_or(i64::MAX, |next| next.start_beat().get());
        let count = (next_anchor - anchor).unsigned_abs().div_ceil(ticks as u64);
        let mut local = first_tick.saturating_sub(anchor).max(0) as u64 / ticks as u64;
        if anchor <= first_tick && first_tick < next_anchor {
            start_bar = segment_bar + local;
        }
        while local < count {
            let tick = anchor.saturating_add((local as i64).saturating_mul(ticks));
            if tick > last_tick {
                break;
            }
            let sample = tempo
                .beat_to_sample(BeatTick::new(tick).expect("bar tick"))
                .get()
                .max(0) as u64;
            let Some(x) = x_at(range, sample, width) else {
                local += 1;
                continue;
            };
            line(img, x, BAR);
            let number = segment_bar + local;
            if x >= label_end {
                bars.push(json!({"number":number,"sample":sample,"x_pixel":x}));
                let text = number.to_string();
                label(img, x + 2, 3, &text);
                label_end = x + (text.len() as u32 * 8 + 8).max(28);
            }
            // Account for skipped bars via the musical anchor, without rendering
            // arbitrarily many grid lines in the same few pixels.
            let duration = range.end_sample - range.start_sample;
            let next_sample = range.start_sample
                + (u64::from((x + 4).min(width)) * duration).div_ceil(u64::from(width));
            let jump = beat_at(next_sample).saturating_sub(anchor).max(0) as u64 / ticks as u64;
            local = (local + 1).max(jump);
        }
        segment_bar += count;
    }
    let mut markers = Vec::new();
    let mut marker_labels_omitted = 0;
    for marker in project.markers() {
        let sample = marker.position.resolve_to_sample(tempo).get().max(0) as u64;
        if let Some(x) = x_at(range, sample, width) {
            line(img, x, MARKER);
            if markers.len() < 64 {
                markers.push(json!({"name":marker.name.chars().take(96).collect::<String>(),"sample":sample,"x_pixel":x}));
            } else {
                marker_labels_omitted += 1;
            }
        }
    }
    Timeline {
        markers,
        marker_labels_omitted,
        bars,
        start_bar,
    }
}

fn blend(img: &mut RgbImage, x: u32, y: u32, color: Rgb<u8>) {
    let pixel = img.get_pixel_mut(x, y);
    pixel.0 =
        std::array::from_fn(|i| ((3 * u16::from(pixel.0[i]) + u16::from(color.0[i])) / 4) as u8);
}

fn draw_regions(
    img: &mut RgbImage,
    project: &Project,
    track: &float_core::Track,
    range: SampleRange,
    top: u32,
) {
    let width = img.width();
    let mut columns = vec![BACKGROUND; width as usize];
    let mut edges = vec![false; width as usize];
    for (index, clip) in track.clips().iter().enumerate() {
        let start = clip
            .placement
            .resolve_to_sample(project.meta().tempo_map())
            .get()
            .max(0) as u64;
        let end = start.saturating_add(project_length_for_clip(project, clip));
        if start >= range.end_sample || end <= range.start_sample {
            continue;
        }
        let left = x_at(range, start, width).unwrap_or(0);
        let right = x_at(range, end, width).unwrap_or(width).max(left + 1);
        columns[left as usize..right as usize].fill(if index.is_multiple_of(2) {
            REGION
        } else {
            REGION_ALT
        });
        for sample in [start, end] {
            if let Some(x) = x_at(range, sample, width) {
                edges[x as usize] = true;
            }
        }
    }
    for (x, color) in columns.into_iter().enumerate() {
        if color != BACKGROUND {
            for y in top..top + LANE_HEIGHT - 1 {
                let pixel = img.get_pixel_mut(x as u32, y);
                if *pixel == BACKGROUND {
                    *pixel = color;
                }
            }
        }
        if edges[x] {
            for edge in x as u32..(x as u32 + 2).min(width) {
                vertical(img, edge, top + 2, top + 13, BOUNDARY);
            }
        }
    }
}

// Original 3×5 glyphs at 2× scale, independent of installed fonts.
fn label(img: &mut RgbImage, x: u32, y: u32, text: &str) {
    const DIGITS: [[u8; 5]; 10] = [
        [7, 5, 5, 5, 7],
        [2, 6, 2, 2, 7],
        [7, 1, 7, 4, 7],
        [7, 1, 7, 1, 7],
        [5, 5, 7, 1, 1],
        [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7],
        [7, 1, 2, 2, 2],
        [7, 5, 7, 5, 7],
        [7, 5, 7, 1, 7],
    ];
    const UPPER: [[u8; 5]; 26] = [
        [2, 5, 7, 5, 5],
        [6, 5, 6, 5, 6],
        [7, 4, 4, 4, 7],
        [6, 5, 5, 5, 6],
        [7, 4, 6, 4, 7],
        [7, 4, 6, 4, 4],
        [7, 4, 5, 5, 7],
        [5, 5, 7, 5, 5],
        [7, 2, 2, 2, 7],
        [1, 1, 1, 5, 7],
        [5, 5, 6, 5, 5],
        [4, 4, 4, 4, 7],
        [5, 7, 7, 5, 5],
        [5, 7, 7, 7, 5],
        [7, 5, 5, 5, 7],
        [7, 5, 7, 4, 4],
        [7, 5, 5, 7, 1],
        [6, 5, 6, 5, 5],
        [7, 4, 7, 1, 7],
        [7, 2, 2, 2, 2],
        [5, 5, 5, 5, 7],
        [5, 5, 5, 5, 2],
        [5, 5, 7, 7, 5],
        [5, 5, 2, 5, 5],
        [5, 5, 2, 2, 2],
        [7, 1, 2, 4, 7],
    ];
    for (index, glyph) in text.chars().enumerate() {
        let x = x + index as u32 * 8;
        if x + 6 > img.width() || y + 10 > img.height() {
            break;
        }
        let rows = match glyph.to_ascii_uppercase() {
            n @ '0'..='9' => DIGITS[(n as u8 - b'0') as usize],
            upper @ 'A'..='Z' => UPPER[(upper as u8 - b'A') as usize],
            ' ' => [0; 5],
            '&' => [2, 5, 2, 5, 3],
            '-' => [0, 0, 7, 0, 0],
            '_' => [0, 0, 0, 0, 7],
            '.' => [0, 0, 0, 0, 2],
            '(' => [1, 2, 2, 2, 1],
            ')' => [4, 2, 2, 2, 4],
            _ => [7, 1, 2, 0, 2], // ? fallback for unsupported glyphs
        };
        for (row, bits) in rows.into_iter().enumerate() {
            for col in 0..3 {
                let color = if bits & (4 >> col) != 0 {
                    LABEL
                } else {
                    BACKGROUND
                };
                for dy in 0..2 {
                    for dx in 0..2 {
                        img.put_pixel(x + 2 * col + dx, y + 2 * row as u32 + dy, color);
                    }
                }
            }
        }
    }
}

fn levels(pcm: &[f32], cancelled: &AtomicBool) -> ToolResult<(f32, f64)> {
    let (mut peak, mut squares) = (0.0_f32, 0.0);
    for chunk in pcm.chunks(8192) {
        check_cancelled(cancelled)?;
        for &v in chunk.iter().filter(|v| v.is_finite()) {
            peak = peak.max(v.abs());
            squares += f64::from(v).powi(2);
        }
    }
    Ok((peak, (squares / pcm.len().max(1) as f64).sqrt()))
}

fn waveform(
    img: &mut RgbImage,
    top: u32,
    pcm: &[f32],
    cancelled: &AtomicBool,
) -> ToolResult<(f32, f64)> {
    let center = top + LANE_HEIGHT / 2;
    let frames = pcm.len() / 2;
    let width = img.width() as usize;
    let mut peak = 0.0_f32;
    let mut squares = 0.0_f64;
    for x in 0..width {
        check_cancelled(cancelled)?;
        let span = &pcm[(x * frames / width) * 2..((x + 1) * frames / width) * 2];
        let (lo, hi) = span.iter().copied().filter(|v| v.is_finite()).fold(
            (f32::INFINITY, f32::NEG_INFINITY),
            |(lo, hi), v| {
                let sample = f64::from(v);
                squares += sample * sample;
                (lo.min(v), hi.max(v))
            },
        );
        if lo <= hi {
            peak = peak.max(lo.abs()).max(hi.abs());
        }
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
    Ok((peak, (squares / pcm.len().max(1) as f64).sqrt()))
}

fn frequency_bounds(rate: u32) -> (f64, f64) {
    let high = (f64::from(rate) / 2.0).min(20_000.0);
    (20.0_f64.min(high / 10.0), high)
}

fn spectrogram(
    img: &mut RgbImage,
    pcm: &[f32],
    rate: u32,
    cancelled: &AtomicBool,
) -> ToolResult<()> {
    let (width, total_height) = img.dimensions();
    let height = total_height - HEADER;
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
        check_cancelled(cancelled)?;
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
            let t = ((10.0 * p.log10() - FLOOR_DB) / (CEILING_DB - FLOOR_DB)).clamp(0.0, 1.0);
            img.put_pixel(x, HEADER + y as u32, magma(t));
        }
    }
    for (hz, text) in FREQUENCY_TICKS.into_iter().zip(["100HZ", "1KHZ", "10KHZ"]) {
        if f64::from(hz) <= high {
            let fraction = 1.0 - (f64::from(hz) / low).ln() / (high / low).ln();
            let y = HEADER + (fraction * f64::from(height - 1)).round() as u32;
            for x in 0..width {
                blend(img, x, y, Rgb([110, 120, 135]));
            }
            label(img, 3, y.saturating_sub(12).max(HEADER), text);
        }
    }
    Ok(())
}

fn magma(t: f64) -> Rgb<u8> {
    // Sixteen samples of Smith and van der Walt's Magma colormap (CC0), with linear interpolation.
    // https://github.com/BIDS/colormap/blob/master/colormaps.py
    const PALETTE: [[u8; 3]; 16] = [
        [0, 0, 4],
        [11, 9, 36],
        [32, 17, 75],
        [59, 15, 112],
        [87, 21, 126],
        [114, 31, 129],
        [140, 41, 129],
        [168, 50, 125],
        [196, 60, 117],
        [222, 73, 104],
        [241, 96, 93],
        [250, 127, 94],
        [254, 159, 109],
        [254, 191, 132],
        [253, 222, 160],
        [252, 253, 191],
    ];
    let index = t * (PALETTE.len() - 1) as f64;
    let left = PALETTE[index as usize];
    let right = PALETTE[(index as usize + 1).min(PALETTE.len() - 1)];
    Rgb(std::array::from_fn(|i| {
        (f64::from(left[i]) + (f64::from(right[i]) - f64::from(left[i])) * index.fract()).round()
            as u8
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_budget_caps_aggregate_work_including_a_late_preroll() {
        let request = SampleRange {
            start_sample: 345_600_000,
            end_sample: 345_680_000,
        };
        let (range, preroll, lanes) = plan_render(request, 96_000, 30);
        assert_eq!(range, request);
        assert_eq!(preroll, request.start_sample - 192_000);
        assert_eq!(lanes, MAX_LANES);
        assert_eq!((range.end_sample - preroll) * lanes as u64, 3_264_000);
    }

    #[test]
    fn render_budget_keeps_the_song_before_dropping_tracks_and_bounds_oversize_ranges() {
        let song = SampleRange {
            start_sample: 0,
            end_sample: 17_280_000,
        };
        assert_eq!(plan_render(song, 96_000, 12), (song, 0, 12));
        let long = SampleRange {
            start_sample: 0,
            end_sample: 40_000_000,
        };
        let (range, preroll, lanes) = plan_render(long, 96_000, 12);
        assert_eq!(range.end_sample, MAX_LANE_FRAMES);
        assert_eq!(lanes, 8);
        assert!((range.end_sample - preroll) * lanes as u64 <= MAX_FRAME_LANES);
    }
    #[test]
    fn compact_visual_stem_is_bit_exact_and_keeps_latency_dependencies() {
        use float_core::{
            AudioClipContent, Clip, ClipContent, ClipExtent, ClipFades, ClipId, ClipPlacement,
            CommandBus, Db, EffectInstance, InstanceId, MediaAsset, MediaId, MediaStorageMode,
            MixerState, PluginBackendKind, PluginId, ProjectId, ProjectMeta, StretchMode, TempoMap,
            TimeSignature, Track, TrackMixState,
        };
        use float_engine::{EngineService, EngineServiceThread};
        use float_media::MediaBuffer;
        use std::collections::HashMap;
        use uuid::Uuid;

        let id = Uuid::from_u128;
        let media = MediaId::from_uuid(id(1));
        let selected = TrackId::from_uuid(id(2));
        let sibling = TrackId::from_uuid(id(3));
        let master = TrackId::from_uuid(id(4));
        let clip = |number| {
            Clip::new(
                ClipId::from_uuid(id(number)),
                ClipPlacement::Absolute {
                    start: SampleTime::ZERO,
                },
                ClipExtent::samples(768).unwrap(),
                ClipContent::Audio(
                    AudioClipContent::new(media, SampleTime::ZERO, 768, StretchMode::None).unwrap(),
                ),
                ClipFades::default(),
                Db::UNITY,
            )
            .unwrap()
        };
        let limiter = |number| {
            EffectInstance::new(
                InstanceId::from_uuid(id(number)),
                PluginId {
                    backend: PluginBackendKind::BuiltIn,
                    id: "float.limiter".into(),
                },
                "Limiter",
                0,
            )
        };
        let fixture = |with_sibling_latency, with_send| {
            let mut tracks = vec![
                Track::with_clips(
                    selected,
                    TrackKind::Audio,
                    "Selected",
                    vec![clip(10)],
                    TrackMixState {
                        solo: true,
                        ..Default::default()
                    },
                ),
                Track::from_parts(
                    sibling,
                    TrackKind::Audio,
                    "Sibling",
                    vec![clip(11)],
                    if with_sibling_latency {
                        vec![limiter(20)]
                    } else {
                        vec![]
                    },
                    vec![],
                    TrackMixState::default(),
                ),
                Track::from_parts(
                    master,
                    TrackKind::Master,
                    "Master",
                    vec![],
                    vec![limiter(21)],
                    vec![],
                    TrackMixState::default(),
                ),
            ];
            let mixer = if with_send {
                let bus = TrackId::from_uuid(id(5));
                tracks.push(Track::new(bus, TrackKind::Bus, "Return"));
                MixerState::with_sends(
                    Some(master),
                    vec![float_core::SendRoute {
                        source: sibling,
                        destination: bus,
                        gain: Db::UNITY,
                        enabled: true,
                        pre_fader: true,
                        source_output: None,
                        destination_input: None,
                    }],
                )
            } else {
                MixerState::new(Some(master))
            };
            Project::new(
                ProjectMeta::new(
                    1,
                    ProjectId::from_uuid(id(30)),
                    48_000,
                    TempoMap::constant(48_000, 120.0).unwrap(),
                    TimeSignature::new(4, 4).unwrap(),
                )
                .unwrap(),
                tracks,
                mixer,
                vec![MediaAsset::new(
                    media,
                    None,
                    "media/proxy/visual.wav",
                    "visual",
                    MediaStorageMode::CopiedOriginal,
                )],
            )
            .unwrap()
        };
        let original = fixture(false, false);
        let mut compact = original.clone();
        compact_isolated_source(&mut compact, selected);
        assert_eq!(
            compact
                .tracks()
                .iter()
                .map(|track| track.id())
                .collect::<Vec<_>>(),
            [selected, master]
        );
        let source: Vec<_> = (0..768)
            .flat_map(|i| {
                let sample = 0.5 * (i as f32 * 0.038).sin();
                [sample, sample * 0.75]
            })
            .collect();
        let media = HashMap::from([(
            media,
            MediaBuffer::new(Arc::<[f32]>::from(source), 2, 48_000).unwrap(),
        )]);
        let service = EngineService::new(CommandBus::new(original.clone()), media, 32).unwrap();
        let (service, runtime) = EngineServiceThread::spawn(service).unwrap();
        drop(runtime);
        let (_, renderer) = service.offline_snapshot().unwrap();
        let before = renderer
            .render_project_target(&original, 64, 704, None)
            .unwrap();
        let after = renderer
            .render_project_target(&compact, 64, 704, None)
            .unwrap();
        assert_eq!(before.samples.len(), 1280);
        assert_eq!(after.samples.len(), 1280);
        for channel in 0..2 {
            assert!(
                before
                    .samples
                    .iter()
                    .skip(channel)
                    .step_by(2)
                    .any(|sample| sample.abs() > 0.05)
            );
        }
        assert!(
            before
                .samples
                .iter()
                .zip(&after.samples)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
        assert_eq!(before.warnings, after.warnings);

        let pdc = fixture(true, false);
        let mut guarded = pdc.clone();
        compact_isolated_source(&mut guarded, selected);
        assert_eq!(
            guarded, pdc,
            "a removed insert could change master input timing"
        );
        let routed = fixture(false, true);
        let mut guarded = routed.clone();
        compact_isolated_source(&mut guarded, selected);
        assert_eq!(
            guarded, routed,
            "a muted sibling still feeds a pre-fader send"
        );
    }

    #[test]
    fn labels_draw_common_punctuation_and_replace_unknown_glyphs_without_stopping() {
        let text = "&-_.() 絵A";
        let mut image = RgbImage::from_pixel(8 * text.chars().count() as u32, 10, BACKGROUND);
        label(&mut image, 0, 0, text);
        for (i, c) in text.chars().enumerate() {
            let cell = image::imageops::crop_imm(&image, i as u32 * 8, 0, 6, 10).to_image();
            assert_eq!(cell.pixels().any(|p| *p == LABEL), c != ' ', "glyph {c}");
        }
    }
}
