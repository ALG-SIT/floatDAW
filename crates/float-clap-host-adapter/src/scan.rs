//! Metadata-only discovery of the plug-ins one CLAP binary exports.
//!
//! Reading a descriptor means running the binary's `clap_entry.init()` and its
//! plug-in factory, which is foreign code. Callers must therefore run
//! [`scan_clap_binary`] in an isolated scanner process, never in the engine or
//! the UI. No plug-in is instantiated or activated here.

use std::path::Path;

use clack_host::entry::PluginEntryError;
use clack_host::prelude::PluginEntry;

/// One plug-in descriptor exported by a CLAP binary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClapDescriptorInfo {
    /// Descriptor `id`, for example `com.example.reverb`. Never empty.
    pub id: String,
    /// User-visible `name`; the id when the descriptor leaves it blank.
    pub name: String,
    /// Descriptor `features`, such as `instrument` or `audio-effect`.
    pub features: Vec<String>,
}

/// What one CLAP binary exports: the descriptors a host can address, and the
/// reason for every descriptor it had to refuse.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ClapBinaryScan {
    /// Descriptors with a valid id, in factory order.
    pub descriptors: Vec<ClapDescriptorInfo>,
    /// One entry per refused descriptor.
    pub rejected: Vec<ClapScanFailure>,
}

/// Why a CLAP binary, or one descriptor in it, could not be inspected.
///
/// Variants are fixed categories so that no file system path or vendor text
/// reaches the catalog, the UI, or a log.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClapScanFailure {
    /// The file is not a loadable dynamic library, or it has no `clap_entry` symbol.
    NotLoadable,
    /// `clap_entry` is present but `init()` returned false.
    EntryInitFailed,
    /// `clap_entry` declares a CLAP version this host cannot read.
    IncompatibleVersion,
    /// `init()` succeeded but the binary offers no plug-in factory.
    MissingFactory,
    /// A descriptor's id is missing, blank, or not valid UTF-8. A host finds a
    /// plug-in by matching the id byte for byte, so a lossy copy would name a
    /// plug-in nothing can ever select; the descriptor is refused instead.
    InvalidDescriptorId,
}

impl ClapScanFailure {
    /// Stable machine-readable category used in the scanner's IPC response.
    pub const fn code(self) -> &'static str {
        match self {
            Self::NotLoadable => "not_loadable",
            Self::EntryInitFailed => "entry_init_failed",
            Self::IncompatibleVersion => "incompatible_version",
            Self::MissingFactory => "missing_factory",
            Self::InvalidDescriptorId => "invalid_descriptor_id",
        }
    }

    /// Parses [`Self::code`] back; unknown codes yield `None`.
    pub fn from_code(code: &str) -> Option<Self> {
        [
            Self::NotLoadable,
            Self::EntryInitFailed,
            Self::IncompatibleVersion,
            Self::MissingFactory,
            Self::InvalidDescriptorId,
        ]
        .into_iter()
        .find(|failure| failure.code() == code)
    }
}

fn classify(error: &PluginEntryError) -> ClapScanFailure {
    match error {
        PluginEntryError::EntryInitFailed => ClapScanFailure::EntryInitFailed,
        PluginEntryError::IncompatibleClapVersion { .. } => ClapScanFailure::IncompatibleVersion,
        _ => ClapScanFailure::NotLoadable,
    }
}

/// Loads a CLAP binary, lists every descriptor it exports, and unloads it.
///
/// `path` is the shared library (Linux, Windows) or the bundle (macOS). Only
/// `init()`, the plug-in factory, and descriptor reads run; nothing is
/// instantiated. A binary that exports no plug-in at all returns an empty scan.
/// Ids are read as strict UTF-8; a descriptor whose id is absent, blank or not
/// UTF-8 is listed in [`ClapBinaryScan::rejected`] while the others are returned.
/// The name is display text and is read lossily.
pub fn scan_clap_binary(path: impl AsRef<Path>) -> Result<ClapBinaryScan, ClapScanFailure> {
    // SAFETY: this adapter is the sole audited foreign-code boundary and this
    // function is documented to run only inside the isolated scanner process. The
    // entry stays owned by this frame, so every descriptor borrowed from the
    // factory is read and copied before the entry is dropped (which runs
    // `deinit()`). A crash inside the binary terminates only that process.
    let entry = unsafe { PluginEntry::load(path.as_ref()) }.map_err(|error| classify(&error))?;
    let factory = entry
        .get_plugin_factory()
        .ok_or(ClapScanFailure::MissingFactory)?;
    let mut scan = ClapBinaryScan::default();
    for descriptor in factory.plugin_descriptors() {
        let Some(id) = strict_descriptor_id(descriptor.id()) else {
            scan.rejected.push(ClapScanFailure::InvalidDescriptorId);
            continue;
        };
        let name = descriptor
            .name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.clone());
        scan.descriptors.push(ClapDescriptorInfo {
            id,
            name,
            features: descriptor
                .features()
                .map(|feature| feature.to_string_lossy().into_owned())
                .collect(),
        });
    }
    Ok(scan)
}

/// The descriptor id exactly as the plug-in wrote it, or `None` when it is absent,
/// blank, or not UTF-8. No lossy substitution: the copy must match the bytes.
fn strict_descriptor_id(id: Option<&std::ffi::CStr>) -> Option<String> {
    id.and_then(|id| id.to_str().ok())
        .filter(|id| !id.trim().is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_codes_round_trip_and_unknown_codes_are_rejected() {
        for failure in [
            ClapScanFailure::NotLoadable,
            ClapScanFailure::EntryInitFailed,
            ClapScanFailure::IncompatibleVersion,
            ClapScanFailure::MissingFactory,
            ClapScanFailure::InvalidDescriptorId,
        ] {
            assert_eq!(ClapScanFailure::from_code(failure.code()), Some(failure));
        }
        assert_eq!(ClapScanFailure::from_code("anything else"), None);
    }

    #[test]
    fn descriptor_ids_are_read_as_strict_utf8_and_blank_ids_are_refused() {
        let id = |bytes: &'static [u8]| {
            strict_descriptor_id(Some(std::ffi::CStr::from_bytes_with_nul(bytes).unwrap()))
        };
        assert_eq!(
            id(b"com.example.\xc3\xa9\0").as_deref(),
            Some("com.example.\u{e9}")
        );
        assert_eq!(
            id(b"bad.\xff\xfe\0"),
            None,
            "invalid UTF-8 must not become U+FFFD"
        );
        assert_eq!(id(b"\0"), None);
        assert_eq!(id(b" \t \0"), None);
        assert_eq!(strict_descriptor_id(None), None);
    }

    #[test]
    fn a_missing_file_is_not_loadable_instead_of_panicking() {
        let directory = std::env::temp_dir().join("float-clap-scan-no-such-file.clap");
        assert_eq!(
            scan_clap_binary(directory),
            Err(ClapScanFailure::NotLoadable)
        );
    }
}
