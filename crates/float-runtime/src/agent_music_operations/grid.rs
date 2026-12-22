//! Bar and clip positions on the project's meter map.
//!
//! Tick arithmetic lives in `float-core` and `facade::advance_musical_bars`;
//! this module only caches bar boundaries so a long note list does not walk the
//! meter map once per note.

use float_core::{Clip, ClipExtent, ClipPlacement, MeterMap, SampleTime, TempoMap};
use float_tools::{ToolError, ToolErrorCode, ToolResult};

/// Highest bar number an operation accepts.
pub(super) const MAX_BARS: u32 = 4096;

/// Largest bar span one operation may read or write.
pub(super) const MAX_SPAN_BARS: u32 = 64;

/// Start tick of every bar, following the meter map (a meter change inside a
/// bar ends that bar early, as `advance_musical_bars` does).
pub(super) struct BarGrid {
    /// `starts[i]` is the first tick of bar `i + 1`.
    starts: Vec<i64>,
}

/// Where a tick falls on the bar grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Located {
    pub bar: u32,
    /// Ticks since the start of the bar.
    pub offset: i64,
    pub bar_len: i64,
}

impl BarGrid {
    pub(super) fn new(meter: &MeterMap) -> Self {
        let mut starts = vec![0_i64];
        while starts.len() <= MAX_BARS as usize {
            let last = *starts.last().unwrap_or(&0);
            let Ok(cursor) = float_core::BeatTick::new(last) else {
                break;
            };
            match crate::facade::advance_musical_bars(meter, cursor, 1) {
                Ok(next) if next.get() > last => starts.push(next.get()),
                _ => break,
            }
        }
        Self { starts }
    }

    /// First tick of `bar` (1-based). `MAX_BARS + 1` is accepted as an end bound.
    pub(super) fn bar_start(&self, bar: u32) -> Option<i64> {
        let index = usize::try_from(bar.checked_sub(1)?).ok()?;
        self.starts.get(index).copied()
    }

    /// Length of `bar` in ticks.
    pub(super) fn bar_len(&self, bar: u32) -> Option<i64> {
        Some(self.bar_start(bar.checked_add(1)?)? - self.bar_start(bar)?)
    }

    /// Finds the bar that contains `tick`. Ticks past the last known bar report
    /// the last bar with a longer offset.
    pub(super) fn locate(&self, tick: i64) -> Located {
        let tick = tick.max(0);
        let after = self.starts.partition_point(|start| *start <= tick);
        let index = after
            .saturating_sub(1)
            .min(self.starts.len().saturating_sub(2));
        let start = self.starts.get(index).copied().unwrap_or(0);
        let next = self.starts.get(index + 1).copied().unwrap_or(start);
        Located {
            bar: u32::try_from(index + 1).unwrap_or(MAX_BARS),
            offset: tick - start,
            bar_len: next - start,
        }
    }
}

/// An inclusive bar range and the tick span it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BarRange {
    pub first: u32,
    pub last: u32,
    pub start: i64,
    pub end: i64,
}

impl BarRange {
    pub(super) fn label(&self) -> String {
        bars_label(self.first, self.last)
    }
}

pub(super) fn bars_label(first: u32, last: u32) -> String {
    if first == last {
        first.to_string()
    } else {
        format!("{first}-{last}")
    }
}

fn bars_error(message: impl Into<String>) -> ToolError {
    ToolError::new(ToolErrorCode::Validation, message)
        .with_detail("field", serde_json::json!("bars"))
        .with_hint("Use one-based bars such as \"1-4\" or \"3\".")
}

/// Parses `"3"` or `"1-8"` into a bar range of at most `max_span` bars.
pub(super) fn parse_bars(spec: &str, grid: &BarGrid, max_span: u32) -> ToolResult<BarRange> {
    let text = spec.trim();
    let (first, last) = match text.split_once('-') {
        Some((first, last)) => (first.trim(), last.trim()),
        None => (text, text),
    };
    let number = |part: &str| {
        part.parse::<u32>()
            .map_err(|_| bars_error(format!("\"{text}\" is not a bar range.")))
    };
    let (first, last) = (number(first)?, number(last)?);
    if first == 0 {
        return Err(bars_error("Bars are numbered from 1."));
    }
    if last < first {
        return Err(bars_error(format!(
            "Bar range {first}-{last} ends before it starts."
        )));
    }
    if last > MAX_BARS {
        return Err(bars_error(format!(
            "Bars above {MAX_BARS} are not supported."
        )));
    }
    if last - first + 1 > max_span {
        return Err(bars_error(format!(
            "Bar range {first}-{last} is longer than {max_span} bars; split it into smaller ranges."
        )));
    }
    let (Some(start), Some(end)) = (grid.bar_start(first), grid.bar_start(last + 1)) else {
        return Err(bars_error("Bar range is beyond the supported timeline."));
    };
    Ok(BarRange {
        first,
        last,
        start,
        end,
    })
}

/// Start and end tick of a clip on the musical timeline.
pub(super) fn clip_span(clip: &Clip, tempo: &TempoMap) -> (i64, i64) {
    let start_sample = clip.placement.resolve_to_sample(tempo);
    let start = match clip.placement {
        ClipPlacement::Musical { start } => start.get(),
        ClipPlacement::Absolute { start } => tempo.sample_to_beat(start).get(),
    };
    let end = match clip.extent {
        ClipExtent::Musical { len } => start.saturating_add(len.get()),
        ClipExtent::Samples { len } => SampleTime::new(start_sample.get().saturating_add(len))
            .map_or(start, |end| tempo.sample_to_beat(end).get()),
    };
    (start, end.max(start))
}
