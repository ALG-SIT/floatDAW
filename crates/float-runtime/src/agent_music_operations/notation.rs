//! The `float-notes-v1` note notation: one note per line as
//! `position pitch length velocity`, for example `2:1.5 E4 1/2 80`.
//!
//! Parsing is exact: beats and lengths are rationals, converted to ticks with
//! `TICKS_PER_QUARTER` and rounded to the nearest tick only when they do not
//! land on one. Printing reverses it, so a printed list parses back to the
//! same ticks.

use super::grid::{BarGrid, MAX_BARS};
use float_core::TICKS_PER_QUARTER;
use float_tools::{ToolError, ToolErrorCode, ToolResult};
use serde_json::json;

pub(super) const DEFAULT_VELOCITY: u8 = 96;
/// Notes accepted in one call.
pub(super) const MAX_NOTES: usize = 4096;
const MAX_REPORTED_ERRORS: usize = 8;
const MAX_REPORTED_ROUNDINGS: usize = 12;

/// One note on the project timeline (not clip-local).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TimelineNote {
    pub start: i64,
    pub len: i64,
    pub key: u8,
    pub velocity: u8,
    /// MIDI channel 0-15 (written `ch=1`..`ch=16`; channel 1 is the default).
    pub channel: u8,
}

pub(super) struct ParsedNotes {
    pub notes: Vec<TimelineNote>,
    /// Source line of each note, in `notes` order.
    pub lines: Vec<usize>,
    pub rounding: Vec<String>,
}

#[derive(Clone, Copy)]
struct Ratio {
    n: i128,
    d: i128,
}

impl Ratio {
    fn add(self, other: Self) -> Option<Self> {
        Some(Self {
            n: self
                .n
                .checked_mul(other.d)?
                .checked_add(other.n.checked_mul(self.d)?)?,
            d: self.d.checked_mul(other.d)?,
        })
    }

    fn sub_one(self) -> Option<Self> {
        Some(Self {
            n: self.n.checked_sub(self.d)?,
            d: self.d,
        })
    }

    fn is_negative(self) -> bool {
        self.n < 0
    }

    fn is_zero(self) -> bool {
        self.n == 0
    }

    /// Ticks for this many quarter notes, and whether rounding was needed.
    fn to_ticks(self) -> Option<(i64, bool)> {
        let scaled = self.n.checked_mul(i128::from(TICKS_PER_QUARTER))?;
        let ticks = scaled
            .checked_mul(2)?
            .checked_add(self.d)?
            .checked_div(self.d.checked_mul(2)?)?;
        let rounded = scaled % self.d != 0;
        Some((i64::try_from(ticks).ok().filter(|t| *t < 1 << 50)?, rounded))
    }
}

fn digits(text: &str) -> Result<i128, String> {
    if text.is_empty() || text.len() > 12 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("\"{text}\" is not a number"));
    }
    text.parse()
        .map_err(|_| format!("\"{text}\" is not a number"))
}

fn parse_term(term: &str) -> Result<Ratio, String> {
    if let Some((numerator, denominator)) = term.split_once('/') {
        let (numerator, denominator) = (digits(numerator)?, digits(denominator)?);
        if denominator == 0 {
            return Err(format!("\"{term}\" divides by zero"));
        }
        return Ok(Ratio {
            n: numerator,
            d: denominator,
        });
    }
    if let Some((whole, fraction)) = term.split_once('.') {
        if whole.is_empty() && fraction.is_empty() {
            return Err(format!("\"{term}\" is not a number"));
        }
        let whole_value = if whole.is_empty() { 0 } else { digits(whole)? };
        if fraction.is_empty() {
            return Ok(Ratio {
                n: whole_value,
                d: 1,
            });
        }
        // Generated note lists commonly contain the full decimal serialization
        // of an f64. Keep this exact (not an f64 parse) until tick rounding, while
        // retaining a finite precision bound and the 12-digit integer limits.
        if fraction.len() > 18 || !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("\"{term}\" must have at most 18 decimal places"));
        }
        let fraction_value = fraction
            .parse::<i128>()
            .map_err(|_| format!("\"{term}\" is not a number"))?;
        let scale = 10_i128.pow(fraction.len() as u32);
        return Ok(Ratio {
            n: whole_value * scale + fraction_value,
            d: scale,
        });
    }
    Ok(Ratio {
        n: digits(term)?,
        d: 1,
    })
}

/// Parses `2`, `2.5`, `1/3`, `4/3` or `1+1/3`.
fn parse_ratio(text: &str) -> Result<Ratio, String> {
    let mut total = Ratio { n: 0, d: 1 };
    for term in text.split('+') {
        total = total
            .add(parse_term(term)?)
            .ok_or_else(|| format!("\"{text}\" is too large"))?;
    }
    Ok(total)
}

const NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

/// Parses a note name (`C4` = 60, `C#4`, `Db4`) or a MIDI number 0-127.
pub(super) fn parse_pitch(token: &str) -> Result<u8, String> {
    if token.bytes().all(|b| b.is_ascii_digit()) && !token.is_empty() {
        return token
            .parse::<u8>()
            .ok()
            .filter(|key| *key <= 127)
            .ok_or_else(|| format!("pitch {token} is outside 0-127"));
    }
    let mut chars = token.chars();
    let letter = chars.next().map(|c| c.to_ascii_uppercase());
    let base: i32 = match letter {
        Some('C') => 0,
        Some('D') => 2,
        Some('E') => 4,
        Some('F') => 5,
        Some('G') => 7,
        Some('A') => 9,
        Some('B') => 11,
        _ => {
            return Err(format!(
                "\"{token}\" is not a pitch; use a name like C4, F#3, Bb2 or a number 0-127"
            ));
        }
    };
    let rest = chars.as_str();
    let (accidental, octave) = match rest.chars().next() {
        Some('#' | '♯') => (1, &rest[rest.chars().next().map_or(0, char::len_utf8)..]),
        Some('b' | '♭') => (-1, &rest[rest.chars().next().map_or(0, char::len_utf8)..]),
        _ => (0, rest),
    };
    if octave.starts_with('-') {
        return Err(format!(
            "\"{token}\": negative octaves are not accepted; write the MIDI number (0-11 for octave -1)"
        ));
    }
    let octave: i32 = octave
        .parse()
        .ok()
        .filter(|_| octave.bytes().all(|b| b.is_ascii_digit()) && octave.len() == 1)
        .ok_or_else(|| {
            format!("\"{token}\" is not a pitch; the octave is a digit 0-9, as in C4")
        })?;
    let key = (octave + 1) * 12 + base + accidental;
    u8::try_from(key)
        .ok()
        .filter(|key| *key <= 127)
        .ok_or_else(|| format!("\"{token}\" is outside the MIDI range 0-127"))
}

/// Prints a pitch as a name, or as a number below C0 where no name is accepted.
pub(super) fn format_pitch(key: u8) -> String {
    if key < 12 {
        return key.to_string();
    }
    format!(
        "{}{}",
        NAMES[usize::from(key % 12)],
        i32::from(key / 12) - 1
    )
}

fn gcd(mut a: i128, mut b: i128) -> i128 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.abs()
}

/// Prints `ticks` as quarter notes: an integer, a terminating decimal, or a fraction.
pub(super) fn format_quarters(ticks: i64) -> String {
    let (n, d) = (i128::from(ticks), i128::from(TICKS_PER_QUARTER));
    let g = gcd(n, d).max(1);
    let (n, d) = (n / g, d / g);
    if d == 1 {
        return n.to_string();
    }
    for places in 1..=9_u32 {
        let scale = 10_i128.pow(places);
        if scale % d == 0 {
            let scaled = n * (scale / d);
            let text = format!(
                "{}.{:0width$}",
                scaled / scale,
                scaled % scale,
                width = places as usize
            );
            return text.trim_end_matches('0').to_owned();
        }
    }
    format!("{n}/{d}")
}

fn format_position(grid: &BarGrid, tick: i64) -> String {
    let at = grid.locate(tick);
    format!(
        "{}:{}",
        at.bar,
        format_quarters(at.offset + TICKS_PER_QUARTER)
    )
}

/// Prints notes in the notation, sorted by position then pitch.
pub(super) fn format_notes(grid: &BarGrid, notes: &[TimelineNote]) -> String {
    let mut sorted = notes.to_vec();
    sorted.sort_by_key(|note| (note.start, note.key, note.len, note.velocity, note.channel));
    let mut text = String::from("# bar:beat  pitch  length  velocity  [ch=N]\n");
    for note in &sorted {
        let channel = if note.channel == 0 {
            String::new()
        } else {
            format!(" ch={}", note.channel + 1)
        };
        text.push_str(&format!(
            "{:<10} {:<5} {:<8} {}{channel}\n",
            format_position(grid, note.start),
            format_pitch(note.key),
            format_quarters(note.len),
            note.velocity
        ));
    }
    text
}

/// Strips a `#` comment. A `#` starts a comment only at the start of a token,
/// so `C#4` keeps its sharp.
fn strip_comment(line: &str) -> &str {
    let mut previous_blank = true;
    for (index, character) in line.char_indices() {
        if character == '#' && previous_blank {
            return &line[..index];
        }
        previous_blank = character.is_whitespace();
    }
    line
}

fn parse_line(line: &str, grid: &BarGrid) -> Result<(TimelineNote, Vec<&'static str>), String> {
    let mut tokens: Vec<&str> = line.split_whitespace().collect();
    // `ch=N` may follow the length or the velocity.
    let mut channel = 0_u8;
    if let Some(index) = tokens.iter().skip(3).position(|t| t.starts_with("ch=")) {
        let token = tokens.remove(index + 3);
        channel = digits(&token[3..])
            .ok()
            .and_then(|value| u8::try_from(value).ok())
            .filter(|value| (1..=16).contains(value))
            .map(|value| value - 1)
            .ok_or_else(|| format!("channel \"{token}\" must be ch=1 to ch=16"))?;
    }
    if !(3..=4).contains(&tokens.len()) {
        return Err(format!(
            "expected `bar:beat pitch length [velocity] [ch=N]`, found {} field(s)",
            tokens.len()
        ));
    }
    let mut rounded = Vec::new();

    let (bar_text, beat_text) = tokens[0].split_once(':').ok_or_else(|| {
        format!(
            "position \"{}\" must look like bar:beat, e.g. 2:1.5",
            tokens[0]
        )
    })?;
    let bar = digits(bar_text)
        .ok()
        .and_then(|bar| u32::try_from(bar).ok())
        .filter(|bar| (1..=MAX_BARS).contains(bar))
        .ok_or_else(|| format!("bar \"{bar_text}\" must be a whole number from 1 to {MAX_BARS}"))?;
    let beat = parse_ratio(beat_text)?;
    let offset_ratio = beat.sub_one().filter(|ratio| !ratio.is_negative());
    let Some(offset_ratio) = offset_ratio else {
        return Err(format!(
            "beat \"{beat_text}\" must be 1 or more (beats count from 1)"
        ));
    };
    let (offset, offset_rounded) = offset_ratio
        .to_ticks()
        .ok_or_else(|| format!("beat \"{beat_text}\" is too large"))?;
    let bar_len = grid.bar_len(bar).filter(|len| *len > 0);
    let bar_start = grid.bar_start(bar);
    let (Some(bar_len), Some(bar_start)) = (bar_len, bar_start) else {
        return Err(format!("bar {bar} is beyond the supported timeline"));
    };
    if offset >= bar_len {
        return Err(format!(
            "beat {beat_text} is past the end of bar {bar}, which has {} beat(s)",
            format_quarters(bar_len)
        ));
    }
    if offset_rounded {
        rounded.push("position");
    }

    let pitch = parse_pitch(tokens[1])?;

    let length = parse_ratio(tokens[2])?;
    if length.is_zero() {
        return Err(format!("length \"{}\" must be above 0", tokens[2]));
    }
    let (len, length_rounded) = length
        .to_ticks()
        .ok_or_else(|| format!("length \"{}\" is too large", tokens[2]))?;
    if len == 0 {
        return Err(format!(
            "length \"{}\" is shorter than one tick (1/{TICKS_PER_QUARTER} of a quarter note)",
            tokens[2]
        ));
    }
    if length_rounded {
        rounded.push("length");
    }

    let velocity = match tokens.get(3) {
        None => DEFAULT_VELOCITY,
        Some(token) => digits(token)
            .ok()
            .and_then(|value| u8::try_from(value).ok())
            .filter(|value| (1..=127).contains(value))
            .ok_or_else(|| format!("velocity \"{token}\" must be a whole number from 1 to 127"))?,
    };

    Ok((
        TimelineNote {
            start: bar_start + offset,
            len,
            key: pitch,
            velocity,
            channel,
        },
        rounded,
    ))
}

fn notes_error(errors: &[(usize, String)], total: usize) -> ToolError {
    let (line, reason) = &errors[0];
    let mut error = ToolError::new(
        ToolErrorCode::Validation,
        format!(
            "Cannot read the notes: line {line}: {reason}{}",
            if total > 1 {
                format!(" ({total} lines have problems)")
            } else {
                String::new()
            }
        ),
    )
    .with_detail("field", json!("notes"))
    .with_detail(
        "errors",
        json!(
            errors
                .iter()
                .map(|(line, reason)| json!({"line": line, "reason": reason}))
                .collect::<Vec<_>>()
        ),
    )
    .with_hint(
        "Write one note per line as `bar:beat pitch length [velocity] [ch=N]`, e.g. `1:1 C4 1 96`. No notes were changed.",
    );
    if total > errors.len() {
        error = error.with_detail("more_errors", json!(total - errors.len()));
    }
    error
}

/// Parses a note list against the project's bars.
pub(super) fn parse_notes(text: &str, grid: &BarGrid) -> ToolResult<ParsedNotes> {
    let mut notes = Vec::new();
    let mut lines = Vec::new();
    let mut errors = Vec::new();
    let mut error_total = 0;
    let mut rounding = Vec::new();
    let mut rounding_total = 0;
    for (index, raw) in text.lines().enumerate() {
        let line_number = index + 1;
        let content = strip_comment(raw).trim();
        if content.is_empty() {
            continue;
        }
        match parse_line(content, grid) {
            Ok((note, rounded)) => {
                if !rounded.is_empty() {
                    rounding_total += 1;
                    if rounding.len() < MAX_REPORTED_ROUNDINGS {
                        rounding.push(format!(
                            "line {line_number}: {} rounded to the nearest tick (1/{TICKS_PER_QUARTER} quarter note)",
                            rounded.join(" and ")
                        ));
                    }
                }
                notes.push(note);
                lines.push(line_number);
            }
            Err(reason) => {
                error_total += 1;
                if errors.len() < MAX_REPORTED_ERRORS {
                    errors.push((line_number, reason));
                }
            }
        }
        if notes.len() > MAX_NOTES {
            return Err(ToolError::new(
                ToolErrorCode::Validation,
                format!(
                    "A call accepts at most {MAX_NOTES} notes; split the part into bar ranges."
                ),
            )
            .with_detail("field", json!("notes")));
        }
    }
    if error_total > 0 {
        return Err(notes_error(&errors, error_total));
    }
    if rounding_total > rounding.len() {
        rounding.push(format!(
            "...and {} more notes were rounded",
            rounding_total - rounding.len()
        ));
    }
    Ok(ParsedNotes {
        notes,
        lines,
        rounding,
    })
}
