//! Sounds for third-party plug-ins that load without opening the plug-in
//! window (ADR-0111).
//!
//! A sound is a complete plug-in state from one of three sources:
//!
//! - **NKS presets** (`.nksf`, `.nksfx`): Native Instruments' preset format,
//!   also shipped by UJAM, Universal Audio, iZotope, Waves and others. The
//!   `PCHK` chunk holds the plug-in state after a 4-byte version.
//! - **VST3 presets** (`.vstpreset`): Steinberg's preset format. The `Comp`
//!   chunk holds the component state.
//! - **The sound library**: states saved from this app with
//!   `save_plugin_preset`, stored as VST3 presets or opaque AU state containers. Sample players such as
//!   Kontakt keep their instruments in encrypted library files that only the
//!   plug-in can read, so a Kontakt sound is reused from a state the plug-in
//!   produced itself.
//!
//! NI effect parameter maps need a component envelope. Other states use the same
//! `LoadPluginPreset` path as a restored project.

use crate::plugin_catalog::PluginCatalogEntry;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Directory of saved sounds inside the app configuration directory.
pub(crate) const LIBRARY_DIR: &str = "sound-library";
/// Cache of the scanned preset headers inside the app configuration directory.
const INDEX_FILE: &str = "plugin-preset-index.json";
const INDEX_VERSION: u32 = 2;
/// Largest preset file read whole.
const MAX_PRESET_BYTES: u64 = 64 * 1024 * 1024;
/// Largest metadata chunk read while indexing.
const MAX_META_CHUNK: u32 = 1024 * 1024;

/// Where a preset came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PresetSource {
    Nks,
    Vst3Preset,
    Library,
}

/// The plug-in a preset file names, before it is matched to the catalog.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "value")]
pub(crate) enum PresetTarget {
    /// A VST3 class ID as 32 upper-case hex digits.
    Vst3Class(String),
    /// A VST2 unique ID. Native Instruments and Steinberg-wrapped plug-ins
    /// derive the VST3 class ID from it: `"VST"`, the four ID bytes, then
    /// the start of the lower-case name.
    Vst2Magic(u32),
    /// Exact backend-qualified Audio Unit component identifier.
    AudioUnit(String),
}

/// One indexed preset file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct PresetHeader {
    pub path: PathBuf,
    pub source: PresetSource,
    pub name: String,
    pub target: PresetTarget,
    #[serde(default)]
    pub vendor: Option<String>,
    /// Bank chain, for example `["Massive X", "Wake Library"]`.
    #[serde(default)]
    pub bank: Vec<String>,
    /// Sound types and characters, for example `["Bass", "Sub", "Dark"]`.
    #[serde(default)]
    pub tags: Vec<String>,
    size: u64,
    modified_ms: u64,
}

/// A preset matched to an installed plug-in.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct PluginPreset {
    pub preset_id: String,
    pub name: String,
    pub plugin_id: String,
    pub plugin_name: String,
    pub source: PresetSource,
    pub bank: Vec<String>,
    pub tags: Vec<String>,
    #[serde(skip)]
    pub path: PathBuf,
}

/// Stable ID of a preset file.
pub(crate) fn preset_id(path: &Path) -> String {
    blake3::hash(path.to_string_lossy().as_bytes()).to_hex()[..16].to_owned()
}

// ---------------------------------------------------------------------------
// MessagePack (the NKS metadata chunks)

fn msgpack(data: &[u8]) -> Option<Value> {
    let mut cursor = 0;
    let value = msgpack_value(data, &mut cursor, 0)?;
    Some(value)
}

fn msgpack_value(data: &[u8], at: &mut usize, depth: u32) -> Option<Value> {
    if depth > 32 {
        return None;
    }
    let take = |at: &mut usize, n: usize| -> Option<&[u8]> {
        let bytes = data.get(*at..*at + n)?;
        *at += n;
        Some(bytes)
    };
    let be = |bytes: &[u8]| {
        bytes
            .iter()
            .fold(0_u64, |acc, b| (acc << 8) | u64::from(*b))
    };
    let tag = *take(at, 1)?.first()?;
    let string = |at: &mut usize, n: usize| -> Option<Value> {
        Some(Value::String(
            String::from_utf8_lossy(take(at, n)?).into_owned(),
        ))
    };
    let array = |at: &mut usize, n: usize| -> Option<Value> {
        (0..n)
            .map(|_| msgpack_value(data, at, depth + 1))
            .collect::<Option<Vec<_>>>()
            .map(Value::Array)
    };
    let map = |at: &mut usize, n: usize| -> Option<Value> {
        let mut out = Map::new();
        for _ in 0..n {
            let key = match msgpack_value(data, at, depth + 1)? {
                Value::String(key) => key,
                other => other.to_string(),
            };
            out.insert(key, msgpack_value(data, at, depth + 1)?);
        }
        Some(Value::Object(out))
    };
    match tag {
        0x00..=0x7f => Some(Value::from(tag)),
        0x80..=0x8f => map(at, usize::from(tag & 0x0f)),
        0x90..=0x9f => array(at, usize::from(tag & 0x0f)),
        0xa0..=0xbf => string(at, usize::from(tag & 0x1f)),
        0xc0 => Some(Value::Null),
        0xc2 => Some(Value::Bool(false)),
        0xc3 => Some(Value::Bool(true)),
        0xc4 | 0xd9 => {
            let n = usize::from(*take(at, 1)?.first()?);
            string(at, n)
        }
        0xc5 | 0xda => {
            let n = be(take(at, 2)?) as usize;
            string(at, n)
        }
        0xc6 | 0xdb => {
            let n = be(take(at, 4)?) as usize;
            string(at, n)
        }
        0xca => Some(Value::from(f64::from(f32::from_bits(
            be(take(at, 4)?) as u32
        )))),
        0xcb => Some(Value::from(f64::from_bits(be(take(at, 8)?)))),
        0xcc => Some(Value::from(be(take(at, 1)?))),
        0xcd => Some(Value::from(be(take(at, 2)?))),
        0xce => Some(Value::from(be(take(at, 4)?))),
        0xcf => Some(Value::from(be(take(at, 8)?))),
        0xd0 => Some(Value::from(i64::from(take(at, 1)?[0] as i8))),
        0xd1 => Some(Value::from(i64::from(be(take(at, 2)?) as u16 as i16))),
        0xd2 => Some(Value::from(i64::from(be(take(at, 4)?) as u32 as i32))),
        0xd3 => Some(Value::from(be(take(at, 8)?) as i64)),
        0xdc => {
            let n = be(take(at, 2)?) as usize;
            array(at, n)
        }
        0xdd => {
            let n = be(take(at, 4)?) as usize;
            array(at, n)
        }
        0xde => {
            let n = be(take(at, 2)?) as usize;
            map(at, n)
        }
        0xdf => {
            let n = be(take(at, 4)?) as usize;
            map(at, n)
        }
        0xe0..=0xff => Some(Value::from(i64::from(tag as i8))),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// NKS (RIFF "NIKS")

/// Reads the RIFF chunks of an NKS file. With `only_meta`, the body of every
/// chunk other than `NISI` and `PLID` is skipped and reading stops at `PCHK`.
fn nks_chunks(path: &Path, only_meta: bool) -> Option<BTreeMap<[u8; 4], Vec<u8>>> {
    let mut file = std::fs::File::open(path).ok()?;
    let file_size = file.metadata().ok()?.len();
    let mut head = [0_u8; 12];
    file.read_exact(&mut head).ok()?;
    if &head[0..4] != b"RIFF" || &head[8..12] != b"NIKS" {
        return None;
    }
    let mut chunks = BTreeMap::new();
    loop {
        let mut header = [0_u8; 8];
        if file.read_exact(&mut header).is_err() {
            break;
        }
        let id: [u8; 4] = header[0..4].try_into().ok()?;
        let length = u32::from_le_bytes(header[4..8].try_into().ok()?);
        let padded = u64::from(length) + u64::from(length & 1);
        let remaining = file_size.checked_sub(file.stream_position().ok()?)?;
        if u64::from(length) > MAX_PRESET_BYTES || padded > remaining {
            return None;
        }
        let wanted = !only_meta || matches!(&id, b"NISI" | b"PLID");
        if wanted {
            if only_meta && length > MAX_META_CHUNK {
                return None;
            }
            let mut body = vec![0_u8; length as usize];
            file.read_exact(&mut body).ok()?;
            if length & 1 == 1 {
                file.seek(SeekFrom::Current(1)).ok()?;
            }
            chunks.insert(id, body);
        } else {
            file.seek(SeekFrom::Current(padded as i64)).ok()?;
        }
        if only_meta && (&id == b"PCHK" || chunks.len() == 2) {
            break;
        }
    }
    Some(chunks)
}

fn strings(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => vec![text.clone()],
        Some(Value::Array(items)) => items.iter().flat_map(|item| strings(Some(item))).collect(),
        _ => Vec::new(),
    }
}

fn nks_header(path: &Path, size: u64, modified_ms: u64) -> Option<PresetHeader> {
    let chunks = nks_chunks(path, true)?;
    // Both metadata chunks start with a 4-byte version.
    let info = msgpack(chunks.get(b"NISI")?.get(4..)?)?;
    let plugin = msgpack(chunks.get(b"PLID")?.get(4..)?)?;
    let target = if let Some(uid) = plugin.get("VST3.uid").and_then(Value::as_array) {
        let words = uid.iter().map(Value::as_u64).collect::<Option<Vec<_>>>()?;
        if words.len() != 4 {
            return None;
        }
        PresetTarget::Vst3Class(
            words
                .iter()
                .map(|word| format!("{:08X}", *word as u32))
                .collect(),
        )
    } else {
        PresetTarget::Vst2Magic(plugin.get("VST.magic").and_then(Value::as_u64)? as u32)
    };
    let name = info
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            path.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })?;
    let mut tags = strings(info.get("types"));
    tags.extend(strings(info.get("characters")));
    tags.dedup();
    Some(PresetHeader {
        path: path.to_owned(),
        source: PresetSource::Nks,
        name,
        target,
        vendor: info
            .get("vendor")
            .and_then(Value::as_str)
            .map(str::to_owned),
        bank: strings(info.get("bankchain")),
        tags,
        size,
        modified_ms,
    })
}

// ---------------------------------------------------------------------------
// VST3 presets

const VST3_HEADER: usize = 48;

fn vst3_header(
    path: &Path,
    source: PresetSource,
    size: u64,
    modified_ms: u64,
) -> Option<PresetHeader> {
    let mut file = std::fs::File::open(path).ok()?;
    let mut head = [0_u8; VST3_HEADER];
    file.read_exact(&mut head).ok()?;
    if &head[0..4] != b"VST3" {
        return None;
    }
    let class = std::str::from_utf8(&head[8..40]).ok()?;
    if !class.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some(PresetHeader {
        path: path.to_owned(),
        source,
        name: path.file_stem()?.to_string_lossy().into_owned(),
        target: PresetTarget::Vst3Class(class.to_ascii_uppercase()),
        vendor: None,
        bank: Vec::new(),
        tags: Vec::new(),
        size,
        modified_ms,
    })
}

/// The component state of a VST3 preset (`Comp` chunk).
fn vst3_component_state(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let invalid = || "The VST3 preset file is not valid.".to_owned();
    if bytes.len() < VST3_HEADER || &bytes[0..4] != b"VST3" {
        return Err(invalid());
    }
    let list = usize::try_from(i64::from_le_bytes(
        bytes[40..48].try_into().map_err(|_| invalid())?,
    ))
    .map_err(|_| invalid())?;
    let count_start = list.checked_add(4).ok_or_else(invalid)?;
    let entries_start = count_start.checked_add(4).ok_or_else(invalid)?;
    if bytes.get(list..count_start) != Some(b"List") {
        return Err(invalid());
    }
    let count = i32::from_le_bytes(
        bytes
            .get(count_start..entries_start)
            .ok_or_else(invalid)?
            .try_into()
            .map_err(|_| invalid())?,
    );
    let count = usize::try_from(count).map_err(|_| invalid())?;
    let entries_end = count
        .checked_mul(20)
        .and_then(|size| entries_start.checked_add(size))
        .ok_or_else(invalid)?;
    let entries = bytes.get(entries_start..entries_end).ok_or_else(invalid)?;
    // `entries` is exactly `count * 20` bytes, so every 20-byte slice below is in range.
    for index in 0..count {
        let entry = &entries[index * 20..index * 20 + 20];
        if &entry[0..4] != b"Comp" {
            continue;
        }
        let offset = i64::from_le_bytes(entry[4..12].try_into().map_err(|_| invalid())?);
        let length = i64::from_le_bytes(entry[12..20].try_into().map_err(|_| invalid())?);
        let (offset, length) = (
            usize::try_from(offset).map_err(|_| invalid())?,
            usize::try_from(length).map_err(|_| invalid())?,
        );
        let end = offset.checked_add(length).ok_or_else(invalid)?;
        return bytes
            .get(offset..end)
            .map(<[u8]>::to_vec)
            .ok_or_else(invalid);
    }
    Err("The VST3 preset has no component state.".to_owned())
}

/// Encodes a component state as a VST3 preset with one `Comp` chunk.
pub(crate) fn encode_vst3_preset(class_id: &str, state: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(VST3_HEADER + state.len() + 28);
    out.extend_from_slice(b"VST3");
    out.extend_from_slice(&1_i32.to_le_bytes());
    let mut class = class_id.to_ascii_uppercase().into_bytes();
    class.resize(32, b'0');
    out.extend_from_slice(&class);
    let list = (VST3_HEADER + state.len()) as i64;
    out.extend_from_slice(&list.to_le_bytes());
    out.extend_from_slice(state);
    out.extend_from_slice(b"List");
    out.extend_from_slice(&1_i32.to_le_bytes());
    out.extend_from_slice(b"Comp");
    out.extend_from_slice(&(VST3_HEADER as i64).to_le_bytes());
    out.extend_from_slice(&(state.len() as i64).to_le_bytes());
    out
}

// AU document state is opaque and is not interchangeable with VST3 component
// state or an AU user preset's ClassInfo semantics. Keep its bytes unchanged.
const AU_SOUND_MAGIC: &[u8; 8] = b"FLTAUS01";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuSoundMetadata {
    version: u32,
    plugin_id: String,
    name: String,
    state_hash: String,
}

fn valid_au_id(id: &str) -> bool {
    let Some(id) = id.strip_prefix("au:") else {
        return false;
    };
    let parts: Vec<_> = id.split(':').collect();
    parts.len() == 3 && parts.iter().all(|part| part.len() == 4 && part.is_ascii())
}

/// Encodes opaque AU document state with exact component identity and an integrity hash.
pub(crate) fn encode_au_sound(
    plugin_id: &str,
    name: &str,
    state: &[u8],
) -> Result<Vec<u8>, String> {
    if !valid_au_id(plugin_id) || name.trim().is_empty() || state.is_empty() {
        return Err("The Audio Unit sound has invalid identity, name, or state.".into());
    }
    let metadata = serde_json::to_vec(&AuSoundMetadata {
        version: 1,
        plugin_id: plugin_id.into(),
        name: name.trim().into(),
        state_hash: blake3::hash(state).to_hex().to_string(),
    })
    .map_err(|_| "The Audio Unit sound metadata could not be encoded.")?;
    if metadata.len() > MAX_META_CHUNK as usize
        || 12 + metadata.len() + state.len() > MAX_PRESET_BYTES as usize
    {
        return Err("The Audio Unit sound is too large.".into());
    }
    let mut bytes = Vec::with_capacity(12 + metadata.len() + state.len());
    bytes.extend_from_slice(AU_SOUND_MAGIC);
    bytes.extend_from_slice(&(metadata.len() as u32).to_le_bytes());
    bytes.extend_from_slice(&metadata);
    bytes.extend_from_slice(state);
    Ok(bytes)
}

fn au_sound_metadata(file: &mut std::fs::File) -> Option<AuSoundMetadata> {
    let mut prefix = [0_u8; 12];
    file.read_exact(&mut prefix).ok()?;
    if &prefix[..8] != AU_SOUND_MAGIC {
        return None;
    }
    let length = u32::from_le_bytes(prefix[8..12].try_into().ok()?);
    if length == 0 || length > MAX_META_CHUNK {
        return None;
    }
    let mut metadata = vec![0; length as usize];
    file.read_exact(&mut metadata).ok()?;
    let metadata: AuSoundMetadata = serde_json::from_slice(&metadata).ok()?;
    (metadata.version == 1
        && valid_au_id(&metadata.plugin_id)
        && !metadata.name.trim().is_empty()
        && metadata.state_hash.len() == 64
        && metadata.state_hash.bytes().all(|b| b.is_ascii_hexdigit()))
    .then_some(metadata)
}

fn au_sound_header(path: &Path, size: u64, modified_ms: u64) -> Option<PresetHeader> {
    if size > MAX_PRESET_BYTES {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let metadata = au_sound_metadata(&mut file)?;
    if file.stream_position().ok()? >= size {
        return None;
    }
    Some(PresetHeader {
        path: path.to_owned(),
        source: PresetSource::Library,
        name: metadata.name,
        target: PresetTarget::AudioUnit(metadata.plugin_id),
        vendor: None,
        bank: Vec::new(),
        tags: Vec::new(),
        size,
        modified_ms,
    })
}

// Only these NI effects were verified with the v2 envelope (ADR-0111).
fn ni_effect_id(target: &PresetTarget) -> Option<u32> {
    let id = match target {
        PresetTarget::Vst2Magic(id) => *id,
        PresetTarget::Vst3Class(class) => {
            let suffix = class.strip_prefix("565354")?;
            u32::from_str_radix(suffix.get(..8)?, 16).ok()?
        }
        PresetTarget::AudioUnit(_) => return None,
    };
    matches!(
        &id.to_be_bytes(),
        b"Ni$Q" | b"Ni$M" | b"Ni$N" | b"Ni$L" | b"Ni$K" | b"Ni$I" | b"Ni$J"
    )
    .then_some(id)
}

fn nks_component_state(target: &PresetTarget, state: &[u8]) -> Result<Vec<u8>, String> {
    let Some(id) = ni_effect_id(target) else {
        return Ok(state.to_vec());
    };
    const INVALID: &str = "The NKS effect parameters are invalid or unsupported.";
    // A product ID alone does not imply a complete state. In particular a
    // map containing only preset_state.component is silently ignored too.
    let wrapped = state.starts_with(&id.to_le_bytes());
    let mut end = if wrapped { 8 } else { 0 };
    // Bound the metadata decoder's work. The observed maps are under 1 KiB.
    if state.len() > MAX_META_CHUNK as usize || state.len() <= end {
        return Err(INVALID.into());
    }
    let root = msgpack_value(state, &mut end, 0).ok_or(INVALID)?;
    let component = if wrapped {
        if !root["cached_preset_state"].is_object()
            || !root["controller_maps"].is_object()
            || !root["selected_preset_cache"].is_number()
        {
            return Err(INVALID.into());
        }
        &root["preset_state"]["component"]
    } else if state.starts_with(b"\x81\xaaparameters") {
        &root
    } else {
        return Err(INVALID.into());
    };
    let parameters = component["parameters"].as_object().ok_or(INVALID)?;
    if parameters.is_empty()
        || !parameters.values().all(|entry| {
            entry.as_object().is_some_and(|fields| fields.len() == 1)
                && (entry["value"].is_boolean() || entry["value"].is_number())
        })
        || !matches!(&state[end..], [] | [0])
    {
        return Err(INVALID.into());
    }
    if wrapped {
        return Ok(state.to_vec());
    }
    // Preserve the original numeric encodings. Some PCHK chunks include a
    // trailing zero; it terminates the envelope, not the nested MessagePack.
    let mut wrapped = id.to_le_bytes().to_vec();
    wrapped.extend_from_slice(&2_u32.to_le_bytes());
    // The two preset slots share the same metadata. Use the empty slot's
    // defaults, never a factory path, controller assignments or another sound.
    const PRESET_METADATA: &[u8] =
        b"\xaais_changed\xc2\xabpreset_info\x83\xa8filename\xa0\xaais_factory\xc3\xa4name\xa0";
    wrapped.extend_from_slice(b"\x84\xb3cached_preset_state\x83\xa9component\xc0");
    wrapped.extend_from_slice(PRESET_METADATA);
    wrapped.extend_from_slice(b"\xafcontroller_maps\x80\xacpreset_state\x83\xa9component");
    wrapped.extend_from_slice(&state[..end]);
    wrapped.extend_from_slice(PRESET_METADATA);
    wrapped.extend_from_slice(b"\xb5selected_preset_cache\x00");
    wrapped.push(0);
    Ok(wrapped)
}

/// The plug-in state stored in a preset file.
pub(crate) fn read_state(header: &PresetHeader) -> Result<Vec<u8>, String> {
    let size = std::fs::metadata(&header.path)
        .map_err(|_| "The preset file is no longer available.".to_owned())?
        .len();
    if size > MAX_PRESET_BYTES {
        return Err("The preset file is too large.".to_owned());
    }
    match header.source {
        PresetSource::Nks => {
            let chunks = nks_chunks(&header.path, false)
                .ok_or_else(|| "The NKS preset file is not valid.".to_owned())?;
            let state = chunks
                .get(b"PCHK")
                .and_then(|chunk| chunk.get(4..))
                .filter(|state| !state.is_empty())
                .ok_or("The NKS preset has no plug-in state.")?;
            nks_component_state(&header.target, state)
        }
        PresetSource::Vst3Preset | PresetSource::Library => {
            if let PresetTarget::AudioUnit(expected) = &header.target {
                let mut file = std::fs::File::open(&header.path)
                    .map_err(|_| "The Audio Unit sound could not be read.")?;
                let metadata = au_sound_metadata(&mut file)
                    .filter(|metadata| &metadata.plugin_id == expected)
                    .ok_or("The Audio Unit sound identity is invalid; rescan saved sounds.")?;
                let mut state = Vec::new();
                file.take(MAX_PRESET_BYTES + 1)
                    .read_to_end(&mut state)
                    .map_err(|_| "The Audio Unit sound state could not be read.")?;
                if state.is_empty()
                    || state.len() as u64 > MAX_PRESET_BYTES
                    || blake3::hash(&state).to_hex().as_str() != metadata.state_hash
                {
                    return Err("The Audio Unit sound state failed its integrity check.".into());
                }
                return Ok(state);
            }
            let bytes = std::fs::read(&header.path)
                .map_err(|_| "The preset file could not be read.".to_owned())?;
            vst3_component_state(&bytes)
        }
    }
}

// ---------------------------------------------------------------------------
// Scanning

/// Converts a classic Mac path (`FastSSD01:KOMPLETE:Foo Library:`), as NI
/// stores library locations, into a POSIX path.
fn hfs_to_posix(hfs: &str) -> Option<PathBuf> {
    let mut parts = hfs.split(':').filter(|part| !part.is_empty());
    let volume = parts.next()?;
    let rest = parts.collect::<Vec<_>>();
    let mounted = Path::new("/Volumes").join(volume);
    let mut path = if mounted.is_dir() && mounted != Path::new("/Volumes/") {
        mounted
    } else {
        PathBuf::from("/")
    };
    path.extend(rest);
    Some(path)
}

/// Library folders Native Instruments products registered on this Mac.
fn ni_content_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut preferences = vec![PathBuf::from("/Library/Preferences")];
    if let Some(home) = std::env::var_os("HOME") {
        preferences.push(PathBuf::from(home).join("Library/Preferences"));
    }
    for folder in preferences {
        let Ok(entries) = std::fs::read_dir(folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned());
            if !name.is_some_and(|name| {
                name.starts_with("com.native-instruments.") && name.ends_with(".plist")
            }) {
                continue;
            }
            let Ok(plist::Value::Dictionary(values)) = plist::Value::from_file(&path) else {
                continue;
            };
            if let Some(dir) = values
                .get("ContentDir")
                .and_then(plist::Value::as_string)
                .and_then(hfs_to_posix)
                .filter(|dir| dir.is_dir())
            {
                dirs.push(dir);
            }
        }
    }
    dirs.sort();
    dirs.dedup();
    dirs
}

/// Folders searched for preset files, with their depth limit.
fn scan_roots(config_dir: &Path) -> Vec<(PathBuf, usize)> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut roots = vec![
        (PathBuf::from("/Library/Application Support"), 8),
        (PathBuf::from("/Applications/Waves/Data"), 8),
        (PathBuf::from("/Library/Audio/Presets"), 6),
        (config_dir.join(LIBRARY_DIR), 3),
    ];
    if let Some(home) = home {
        roots.push((
            home.join("Library/Application Support/Native Instruments"),
            6,
        ));
        roots.push((home.join("Documents/Native Instruments"), 6));
        roots.push((home.join("Library/Audio/Presets"), 6));
    }
    roots.extend(ni_content_dirs().into_iter().map(|dir| (dir, 5)));
    roots
}

fn modified_ms(metadata: &std::fs::Metadata) -> u64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |time| time.as_millis() as u64)
}

fn source_of(path: &Path, config_dir: &Path) -> Option<PresetSource> {
    let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
    match extension.as_str() {
        "nksf" | "nksfx" => Some(PresetSource::Nks),
        "vstpreset" if path.starts_with(config_dir.join(LIBRARY_DIR)) => {
            Some(PresetSource::Library)
        }
        "vstpreset" => Some(PresetSource::Vst3Preset),
        "floatsound" if path.starts_with(config_dir.join(LIBRARY_DIR)) => {
            Some(PresetSource::Library)
        }
        _ => None,
    }
}

#[derive(Default, Serialize, Deserialize)]
struct IndexFile {
    version: u32,
    presets: Vec<PresetHeader>,
}

/// Scans the preset folders, reusing cached headers of unchanged files, and
/// stores the result in the configuration directory.
pub(crate) fn scan(config_dir: &Path) -> Vec<PresetHeader> {
    scan_in(config_dir, scan_roots(config_dir))
}

fn scan_in(config_dir: &Path, roots: Vec<(PathBuf, usize)>) -> Vec<PresetHeader> {
    let index_path = config_dir.join(INDEX_FILE);
    let cached: BTreeMap<PathBuf, PresetHeader> = std::fs::read(&index_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<IndexFile>(&bytes).ok())
        .filter(|index| index.version == INDEX_VERSION)
        .map(|index| {
            index
                .presets
                .into_iter()
                .map(|preset| (preset.path.clone(), preset))
                .collect()
        })
        .unwrap_or_default();
    let mut found = BTreeMap::new();
    for (root, depth) in roots {
        if !root.is_dir() {
            continue;
        }
        let walker = walkdir::WalkDir::new(&root)
            .max_depth(depth)
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| !entry.file_name().to_string_lossy().starts_with('.'));
        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.into_path();
            let Some(source) = source_of(&path, config_dir) else {
                continue;
            };
            if found.contains_key(&path) {
                continue;
            }
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            let (size, modified) = (metadata.len(), modified_ms(&metadata));
            let header = match cached.get(&path) {
                Some(header) if header.size == size && header.modified_ms == modified => {
                    Some(header.clone())
                }
                _ => match source {
                    PresetSource::Nks => nks_header(&path, size, modified),
                    PresetSource::Library
                        if path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("floatsound")) =>
                    {
                        au_sound_header(&path, size, modified)
                    }
                    other => vst3_header(&path, other, size, modified),
                },
            };
            if let Some(header) = header {
                found.insert(path, header);
            }
        }
    }
    let presets: Vec<PresetHeader> = found.into_values().collect();
    if let Ok(bytes) = serde_json::to_vec(&IndexFile {
        version: INDEX_VERSION,
        presets: presets.clone(),
    }) {
        let temporary = index_path.with_extension(format!("{}.tmp", uuid::Uuid::new_v4()));
        if std::fs::write(&temporary, bytes).is_ok() {
            let _ = std::fs::rename(&temporary, &index_path);
        }
    }
    presets
}

// ---------------------------------------------------------------------------
// Matching to installed plug-ins

/// The catalog plug-in with the same backend and component identity.
pub(crate) fn match_plugin<'a>(
    target: &PresetTarget,
    plugins: &'a [PluginCatalogEntry],
) -> Option<&'a PluginCatalogEntry> {
    let usable = |plugin: &&PluginCatalogEntry| plugin.available && plugin.enabled;
    match target {
        PresetTarget::Vst3Class(class) => {
            let id = format!("vst3:{class}");
            plugins
                .iter()
                .filter(usable)
                .find(|plugin| plugin.id.eq_ignore_ascii_case(&id))
        }
        PresetTarget::Vst2Magic(magic) => {
            let prefix = format!("vst3:565354{:08X}", magic);
            plugins.iter().filter(usable).find(|plugin| {
                plugin
                    .id
                    .to_ascii_uppercase()
                    .starts_with(&prefix.to_ascii_uppercase())
            })
        }
        PresetTarget::AudioUnit(id) => plugins
            .iter()
            .filter(usable)
            .find(|plugin| plugin.id == *id),
    }
}

/// Indexed presets matched to installed plug-ins.
pub(crate) fn resolve(
    headers: &[PresetHeader],
    plugins: &[PluginCatalogEntry],
) -> Vec<PluginPreset> {
    headers
        .iter()
        .filter_map(|header| {
            let plugin = match_plugin(&header.target, plugins)?;
            Some(PluginPreset {
                preset_id: preset_id(&header.path),
                name: header.name.clone(),
                plugin_id: plugin.id.clone(),
                plugin_name: plugin.name.clone(),
                source: header.source,
                bank: header.bank.clone(),
                tags: header.tags.clone(),
                path: header.path.clone(),
            })
        })
        .collect()
}

/// File name for a saved sound: the name without path separators.
pub(crate) fn library_file_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .trim()
        .chars()
        .map(|c| {
            if matches!(
                c,
                '/' | '\\' | ':' | '\0' | '<' | '>' | '"' | '|' | '?' | '*'
            ) || c.is_control()
            {
                '_'
            } else {
                c
            }
        })
        .take(120)
        .collect();
    let mut cleaned = cleaned.trim_matches(['.', ' ']).to_owned();
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if device {
        cleaned.insert(0, '_');
    }
    (!cleaned.is_empty()).then(|| format!("{cleaned}.vstpreset"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn saved_sound_names_are_portable_to_windows() {
        assert_eq!(
            super::library_file_name("Warm Pad"),
            Some("Warm Pad.vstpreset".into())
        );
        assert_eq!(
            super::library_file_name("Bass<lead>\"|?*"),
            Some("Bass_lead_____.vstpreset".into())
        );
        for name in ["NUL", "con", "AUX.txt", "COM1", "LPT9", "COM¹", "LPT²"] {
            assert!(
                super::library_file_name(name).unwrap().starts_with('_'),
                "{name}"
            );
        }
        assert!(
            super::library_file_name("COM10")
                .unwrap()
                .starts_with("COM10")
        );
        assert_eq!(super::library_file_name(" .. "), None);
    }
    use super::*;

    #[test]
    fn nks_chunks_reject_declared_lengths_outside_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.nksf");
        for length in [u32::MAX, MAX_PRESET_BYTES as u32 + 1, 2, 1] {
            let mut bytes = b"RIFF\0\0\0\0NIKSPCHK".to_vec();
            bytes.extend_from_slice(&length.to_le_bytes());
            // For length=1 the body exists, but its required padding does not.
            bytes.push(0);
            std::fs::write(&path, bytes).unwrap();
            assert!(nks_chunks(&path, false).is_none());
            assert!(nks_chunks(&path, true).is_none());
        }
    }

    fn pack_str(out: &mut Vec<u8>, text: &str) {
        assert!(text.len() < 32);
        out.push(0xa0 | text.len() as u8);
        out.extend_from_slice(text.as_bytes());
    }

    fn nks_file(dir: &Path, name: &str, plid: Vec<u8>, state: &[u8]) -> PathBuf {
        let mut nisi = vec![1, 0, 0, 0, 0x84];
        pack_str(&mut nisi, "name");
        pack_str(&mut nisi, name);
        pack_str(&mut nisi, "vendor");
        pack_str(&mut nisi, "Native Instruments");
        pack_str(&mut nisi, "bankchain");
        nisi.push(0x92);
        pack_str(&mut nisi, "Massive X");
        pack_str(&mut nisi, "Wake Library");
        pack_str(&mut nisi, "types");
        nisi.push(0x91);
        nisi.push(0x92);
        pack_str(&mut nisi, "Bass");
        pack_str(&mut nisi, "Sub");
        let mut pchk = vec![1, 0, 0, 0];
        pchk.extend_from_slice(state);
        let mut body = b"NIKS".to_vec();
        for (id, chunk) in [
            (b"NISI", nisi),
            (b"NICA", vec![1, 0, 0, 0, 0x80]),
            (b"PLID", plid),
            (b"PCHK", pchk),
        ] {
            body.extend_from_slice(id);
            body.extend_from_slice(&(chunk.len() as u32).to_le_bytes());
            body.extend_from_slice(&chunk);
            if chunk.len() % 2 == 1 {
                body.push(0);
            }
        }
        let mut file = b"RIFF".to_vec();
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend_from_slice(&body);
        let path = dir.join(format!("{name}.nksf"));
        std::fs::write(&path, file).unwrap();
        path
    }

    fn catalog(id: &str, name: &str) -> PluginCatalogEntry {
        PluginCatalogEntry {
            id: id.into(),
            backend: float_plugin::BackendKind::Vst3,
            support: float_plugin::BackendKind::Vst3.support_level(),
            name: name.into(),
            role: float_plugin::PluginCapability::Instrument,
            available: true,
            availability_reason: None,
            enabled: true,
            bundle_path: None,
        }
    }

    fn nks_state(target: PresetTarget, state: &[u8]) -> Result<Vec<u8>, String> {
        let dir = tempfile::tempdir().unwrap();
        let path = nks_file(dir.path(), "Synthetic", vec![], state);
        read_state(&PresetHeader {
            path,
            source: PresetSource::Nks,
            name: "Synthetic".into(),
            target,
            vendor: None,
            bank: vec![],
            tags: vec![],
            size: 0,
            modified_ms: 0,
        })
    }

    #[test]
    fn nks_ni_effects_wrap_parameters_in_the_v2_component_state() {
        let state = b"\x81\xaaparameters\x81\xa4gain\x81\xa5value\x01";
        for magic in [
            b"Ni$Q", b"Ni$M", b"Ni$N", b"Ni$L", b"Ni$K", b"Ni$I", b"Ni$J",
        ] {
            let id = u32::from_be_bytes(*magic);
            for target in [
                PresetTarget::Vst2Magic(id),
                PresetTarget::Vst3Class(format!("565354{id:08X}000000000000000000")),
            ] {
                let wrapped = nks_state(target.clone(), state).unwrap();
                assert_eq!(&wrapped[..4], &[magic[3], b'$', b'i', b'N']);
                assert_eq!(&wrapped[4..8], &[2, 0, 0, 0]);
                let mut end = 8;
                let root = msgpack_value(&wrapped, &mut end, 0).unwrap();
                assert_eq!(root["preset_state"]["component"], msgpack(state).unwrap());
                let empty = serde_json::json!({
                    "component": null,
                    "is_changed": false,
                    "preset_info": {"filename": "", "is_factory": true, "name": ""}
                });
                assert_eq!(root["cached_preset_state"], empty);
                assert_eq!(root["preset_state"]["preset_info"], empty["preset_info"]);
                assert_eq!(root["preset_state"]["is_changed"], false);
                assert_eq!(root["controller_maps"], serde_json::json!({}));
                assert_eq!(root["selected_preset_cache"], 0);
                assert_eq!(&wrapped[end..], &[0]);
                let padded = [state.as_slice(), &[0]].concat();
                assert_eq!(nks_state(target, &padded).unwrap(), wrapped);
            }
        }
    }

    #[test]
    fn nks_other_products_and_complete_states_pass_through() {
        let state = b"\x81\xaaparameters\x81\xa4gain\x81\xa5value\x01";
        for magic in [b"Ni$H", b"Ni$O", b"Acme"] {
            let target = PresetTarget::Vst2Magic(u32::from_be_bytes(*magic));
            assert_eq!(nks_state(target, state).unwrap(), state);
        }
        let raum = PresetTarget::Vst2Magic(u32::from_be_bytes(*b"Ni$Q"));
        let complete = nks_state(raum.clone(), state).unwrap();
        assert_eq!(nks_state(raum, &complete).unwrap(), complete);
    }

    #[test]
    fn nks_ni_effects_reject_invalid_parameters_before_storing_state() {
        let raum = PresetTarget::Vst2Magic(u32::from_be_bytes(*b"Ni$Q"));
        for malformed in [
            b"Q$iN".as_slice(),
            b"Q$iN\x02\0\0\0\x80\0",
            b"Q$iN\x02\0\0\0\x81\xacpreset_state\x81\xa9component\x81\xaaparameters\x81\xa4gain\x81\xa5value\x01\0",
            b"\x81\xa5other\x80",
        ] {
            assert_eq!(
                nks_state(raum.clone(), malformed).unwrap_err(),
                "The NKS effect parameters are invalid or unsupported."
            );
        }
        for payload in [
            &b""[..],
            b"\x80",
            b"\x81\xa4gain\x80",
            b"\x81\xa4gain\x81\xa5value\xc0",
            b"\x81\xa4gain\x81\xa5value\x01\xff",
        ] {
            let state = [b"\x81\xaaparameters".as_slice(), payload].concat();
            assert_eq!(
                nks_state(raum.clone(), &state).unwrap_err(),
                "The NKS effect parameters are invalid or unsupported."
            );
        }
    }

    #[test]
    fn nks_presets_index_metadata_and_load_the_state_after_the_version() {
        let dir = tempfile::tempdir().unwrap();
        // VST2-style PLID: {"VST.magic": 0x4E692448} ("Ni$H").
        let mut plid = vec![1, 0, 0, 0, 0x81];
        pack_str(&mut plid, "VST.magic");
        plid.push(0xce);
        plid.extend_from_slice(&0x4E69_2448_u32.to_be_bytes());
        let path = nks_file(dir.path(), "Acid Routine", plid, b"massive-state");
        let header = nks_header(&path, 1, 2).unwrap();
        assert_eq!(header.name, "Acid Routine");
        assert_eq!(header.target, PresetTarget::Vst2Magic(0x4E69_2448));
        assert_eq!(header.bank, ["Massive X", "Wake Library"]);
        assert_eq!(header.tags, ["Bass", "Sub"]);
        assert_eq!(read_state(&header).unwrap(), b"massive-state");

        let plugins = [
            catalog("au:aumu:Ni$H:-NI-", "Native Instruments: Massive X"),
            catalog("vst3:5653544E6924486D6173736976652078", "Massive X"),
        ];
        let resolved = resolve(&[header], &plugins);
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].plugin_name, "Massive X");
    }

    #[test]
    fn vst3_uid_presets_match_the_class_and_unknown_plugins_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut plid = vec![1, 0, 0, 0, 0x81];
        pack_str(&mut plid, "VST3.uid");
        plid.push(0x94);
        for word in [0x5653_544E_u32, 0x6924_486D, 0x6173_7369, 0x7665_2078] {
            plid.push(0xce);
            plid.extend_from_slice(&word.to_be_bytes());
        }
        let header = nks_header(&nks_file(dir.path(), "Analog", plid, b"s"), 1, 2).unwrap();
        assert_eq!(
            header.target,
            PresetTarget::Vst3Class("5653544E6924486D6173736976652078".into())
        );
        assert_eq!(
            resolve(
                std::slice::from_ref(&header),
                &[catalog(
                    "vst3:5653544E6924486D6173736976652078",
                    "Massive X"
                )]
            )
            .len(),
            1
        );
        assert!(
            resolve(
                &[header],
                &[catalog("vst3:00000000000000000000000000000000", "Other")]
            )
            .is_empty()
        );
    }

    #[test]
    fn vst3_component_state_rejects_invalid_ranges_and_tables() {
        let valid = encode_vst3_preset("5653544E694B386B6F6E74616B742038", b"state");
        let list = VST3_HEADER + 5;
        for (offset, length) in [(i64::MAX, i64::MAX), (-1, 1), (48, -1), (48, i64::MAX)] {
            let mut bytes = valid.clone();
            bytes[list + 12..list + 20].copy_from_slice(&offset.to_le_bytes());
            bytes[list + 20..list + 28].copy_from_slice(&length.to_le_bytes());
            assert!(vst3_component_state(&bytes).is_err());
        }
        let mut bytes = valid.clone();
        bytes[40..48].copy_from_slice(&i64::MAX.to_le_bytes());
        assert!(vst3_component_state(&bytes).is_err());
        let mut bytes = valid;
        bytes[list + 4..list + 8].copy_from_slice(&i32::MAX.to_le_bytes());
        assert!(vst3_component_state(&bytes).is_err());
    }

    #[test]
    fn saved_sounds_round_trip_through_the_vst3_preset_format() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join(LIBRARY_DIR);
        std::fs::create_dir_all(&library).unwrap();
        let class = "5653544E694B386B6F6E74616B742038";
        let path = library.join(library_file_name("Grand / Piano").unwrap());
        std::fs::write(&path, encode_vst3_preset(class, b"kontakt-state")).unwrap();
        assert!(path.ends_with("Grand _ Piano.vstpreset"));
        let headers = scan_in(dir.path(), vec![(library.clone(), 3)])
            .into_iter()
            .filter(|header| header.path.starts_with(&library))
            .collect::<Vec<_>>();
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].source, PresetSource::Library);
        assert_eq!(headers[0].name, "Grand _ Piano");
        assert_eq!(headers[0].target, PresetTarget::Vst3Class(class.into()));
        assert_eq!(read_state(&headers[0]).unwrap(), b"kontakt-state");
        // The scan is cached for the next query.
        assert!(dir.path().join(INDEX_FILE).is_file());
        assert!(library_file_name(" .. ").is_none());
    }

    #[test]
    fn au_saved_sounds_roundtrip_and_match_only_the_exact_component() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join(LIBRARY_DIR);
        std::fs::create_dir_all(&library).unwrap();
        let id = "au:aumu:Ni$H:-NI-";
        let state = b"opaque AU document state\0\xff";
        let path = library.join("Test.floatsound");
        std::fs::write(&path, encode_au_sound(id, "AU sound", state).unwrap()).unwrap();
        let headers = scan_in(dir.path(), vec![(library.clone(), 3)]);
        assert_eq!(headers.len(), 1);
        assert_eq!(headers[0].name, "AU sound");
        assert_eq!(headers[0].source, PresetSource::Library);
        assert_eq!(read_state(&headers[0]).unwrap(), state);
        assert_eq!(scan_in(dir.path(), vec![(library, 3)]), headers);
        let au = catalog(id, "AU synth");
        let vst = catalog("vst3:5653544E6924486D6173736976652078", "AU synth");
        assert_eq!(
            resolve(&headers, &[vst.clone(), au.clone()])[0].plugin_id,
            id
        );
        assert!(resolve(&headers, &[vst, catalog("au:aumu:ni$h:-NI-", "AU synth")]).is_empty());
        let mut disabled = au;
        disabled.enabled = false;
        assert!(resolve(&headers, &[disabled]).is_empty());

        let other = encode_au_sound("au:aumu:abcd:-NI-", "Other", state).unwrap();
        std::fs::write(&path, other).unwrap();
        assert!(read_state(&headers[0]).is_err());
    }

    #[test]
    fn au_saved_sound_rejects_corruption_oversized_headers_and_unknown_versions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sound.floatsound");
        let encoded = encode_au_sound("au:aumu:Ni$H:-NI-", "AU sound", b"state").unwrap();
        std::fs::write(&path, &encoded).unwrap();
        let header = au_sound_header(&path, encoded.len() as u64, 0).unwrap();
        let mut corrupt = encoded.clone();
        *corrupt.last_mut().unwrap() ^= 1;
        std::fs::write(&path, &corrupt).unwrap();
        assert!(read_state(&header).is_err());
        for length in [0, MAX_META_CHUNK + 1, u32::MAX] {
            let mut bytes = encoded.clone();
            bytes[8..12].copy_from_slice(&length.to_le_bytes());
            std::fs::write(&path, bytes).unwrap();
            assert!(au_sound_header(&path, encoded.len() as u64, 0).is_none());
        }
        let mut unknown = encoded.clone();
        let version = b"\"version\":1";
        let offset = unknown
            .windows(version.len())
            .position(|part| part == version)
            .unwrap();
        unknown[offset + version.len() - 1] = b'2';
        std::fs::write(&path, &unknown).unwrap();
        assert!(au_sound_header(&path, unknown.len() as u64, 0).is_none());
        std::fs::write(&path, &encoded[..encoded.len() - 5]).unwrap();
        assert!(read_state(&header).is_err());
        assert!(encode_au_sound("vst3:abcd", "Sound", b"state").is_err());
        assert!(encode_au_sound("au:aumu:Ni$H:-NI-", "Sound", b"").is_err());
        assert!(encode_au_sound("au:aumu:Ni$H:-NI-", " ", b"state").is_err());
    }

    #[test]
    fn classic_mac_paths_become_posix_paths() {
        assert_eq!(
            hfs_to_posix("NoSuchVolume:Library:Application Support:Native Instruments:Absynth 5:"),
            Some(PathBuf::from(
                "/Library/Application Support/Native Instruments/Absynth 5"
            ))
        );
    }

    #[test]
    fn msgpack_decodes_nested_maps_and_rejects_truncation() {
        let mut data = vec![0x82];
        pack_str(&mut data, "a");
        data.extend_from_slice(&[0x93, 0x01, 0xcd, 0x01, 0x00, 0xc3]);
        pack_str(&mut data, "b");
        data.extend_from_slice(&[0xd9, 3]);
        data.extend_from_slice(b"xyz");
        assert_eq!(
            msgpack(&data).unwrap(),
            serde_json::json!({"a": [1, 256, true], "b": "xyz"})
        );
        assert!(msgpack(&data[..data.len() - 1]).is_none());
    }
}
