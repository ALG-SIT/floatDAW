//! Discovery of external CLAP plug-ins (ADR-0142).
//!
//! Search directories follow the CLAP specification (`clap/entry.h`) plus the
//! `CLAP_PATH` variable. Reading a descriptor runs the plug-in's own code, so it
//! happens only in the `float-vst3-scanner --clap` child, one file per request;
//! a crash, hang or malformed file is that file's failure and nothing else's.
//! Verified results and crash fingerprints reuse the VST3 scan cache and
//! blacklist, kept in their own directory so the two formats never mix.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use float_clap_host_adapter::ClapScanFailure;

use super::{
    BackendKind, ClapBackend, PluginCapability, PluginDescriptor, PluginHostOs, PluginId,
    PluginScanFailure, Vst3CatalogReport, Vst3ScanError, cache_dir, discover_scanner_binary,
    load_cache, run_isolated_scanner, save_cache, scan_catalog_candidates,
};

/// Extra CLAP search directories, separated like `PATH` (`:` on Unix, `;` on Windows).
pub const CLAP_PATH_ENV: &str = "CLAP_PATH";

/// Budget for one discovery pass, matching the VST3 pass so the catalog's scan
/// slot is shared fairly. Files left over are picked up by the next scan.
pub const CLAP_SCAN_BUDGET: Duration = Duration::from_secs(27);

/// Longest a single CLAP file may take to report its descriptors.
const PER_FILE_TIMEOUT: Duration = Duration::from_secs(5);

/// Deepest directory nesting the walk follows. Real installs are one or two
/// levels deep; the cap only stops a pathological tree from stalling a scan.
const MAX_DEPTH: usize = 12;

/// Environment inputs of the search path, injectable so each operating system's
/// layout can be tested on any host.
#[derive(Clone, Debug, Default)]
pub struct ClapSearchEnvironment {
    /// Home directory (`HOME`, or `USERPROFILE` on Windows).
    pub home: Option<PathBuf>,
    /// Value of [`CLAP_PATH_ENV`].
    pub clap_path: Option<OsString>,
    /// `%COMMONPROGRAMFILES%` (Windows).
    pub common_program_files: Option<PathBuf>,
    /// `%LOCALAPPDATA%` (Windows).
    pub local_app_data: Option<PathBuf>,
}

impl ClapSearchEnvironment {
    /// Reads the variables from this process.
    pub fn from_process() -> Self {
        let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
        Self {
            home: var("HOME")
                .or_else(|| var("USERPROFILE"))
                .map(PathBuf::from),
            clap_path: var(CLAP_PATH_ENV),
            common_program_files: var("COMMONPROGRAMFILES")
                .or_else(|| var("CommonProgramFiles"))
                .map(PathBuf::from),
            local_app_data: var("LOCALAPPDATA").map(PathBuf::from),
        }
    }
}

/// The directories the CLAP specification names for `os`, user scope first.
pub fn clap_standard_directories(os: PluginHostOs, env: &ClapSearchEnvironment) -> Vec<PathBuf> {
    let mut directories = Vec::new();
    match os {
        PluginHostOs::Macos => {
            if let Some(home) = &env.home {
                directories.push(home.join("Library/Audio/Plug-Ins/CLAP"));
            }
            directories.push(PathBuf::from("/Library/Audio/Plug-Ins/CLAP"));
        }
        PluginHostOs::Windows => {
            if let Some(local) = &env.local_app_data {
                directories.push(local.join("Programs").join("Common").join("CLAP"));
            }
            if let Some(common) = &env.common_program_files {
                directories.push(common.join("CLAP"));
            }
        }
        PluginHostOs::Linux => {
            if let Some(home) = &env.home {
                directories.push(home.join(".clap"));
            }
            directories.push(PathBuf::from("/usr/lib/clap"));
        }
    }
    directories
}

/// Every directory to search, in the order that decides which file wins when two
/// declare the same descriptor id: caller-supplied directories, then
/// `CLAP_PATH`, then the standard directories. Repeats keep their first place.
pub fn clap_search_directories(
    os: PluginHostOs,
    env: &ClapSearchEnvironment,
    additional: &[PathBuf],
) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = additional.to_vec();
    if let Some(configured) = &env.clap_path {
        directories.extend(std::env::split_paths(configured));
    }
    directories.extend(clap_standard_directories(os, env));
    let mut seen = BTreeSet::new();
    directories
        .retain(|directory| !directory.as_os_str().is_empty() && seen.insert(directory.clone()));
    directories
}

fn is_clap_name(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("clap"))
}

/// Lists `.clap` files under `directories` without loading any code.
///
/// The result is in search order, each directory sorted by file name, so the
/// order does not depend on the file system. A file reached more than once, for
/// example through a symlink or two overlapping search paths, appears once, at
/// the first path that reached it. Missing or unreadable directories are empty.
/// `None` means `deadline` passed before the walk finished.
pub fn collect_clap_files(
    directories: &[PathBuf],
    deadline: Option<Instant>,
) -> Option<Vec<PathBuf>> {
    let mut files = Vec::new();
    let mut seen_files = BTreeSet::new();
    let mut visited_directories = BTreeSet::new();
    for directory in directories {
        walk(
            directory,
            0,
            deadline,
            &mut visited_directories,
            &mut seen_files,
            &mut files,
        )?;
    }
    Some(files)
}

fn walk(
    path: &Path,
    depth: usize,
    deadline: Option<Instant>,
    visited_directories: &mut BTreeSet<PathBuf>,
    seen_files: &mut BTreeSet<PathBuf>,
    files: &mut Vec<PathBuf>,
) -> Option<()> {
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        return None;
    }
    // `metadata` follows symlinks: a link to a plug-in or to a directory of them is
    // honoured, and the canonical path below keeps a link and its target to one entry.
    let Ok(metadata) = std::fs::metadata(path) else {
        return Some(());
    };
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return Some(());
    };
    // On macOS a `.clap` is a bundle directory; elsewhere it is a shared library file.
    if is_clap_name(path)
        && (metadata.is_file() || (metadata.is_dir() && cfg!(target_os = "macos")))
    {
        if seen_files.insert(canonical) {
            files.push(path.to_path_buf());
        }
        return Some(());
    }
    if !metadata.is_dir() || depth > MAX_DEPTH || !visited_directories.insert(canonical) {
        return Some(());
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return Some(());
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .collect();
    children.sort();
    for child in children {
        walk(
            &child,
            depth + 1,
            deadline,
            visited_directories,
            seen_files,
            files,
        )?;
    }
    Some(())
}

/// Maps CLAP `features` to what the plug-in does in a chain.
///
/// Mirrors the VST3 rule: an instrument wins, a note effect is MIDI-only, and
/// anything else, including a plug-in that declares no feature, is an effect.
pub fn clap_capability(features: &[String]) -> PluginCapability {
    let has = |wanted: &str| features.iter().any(|feature| feature == wanted);
    if has("instrument") {
        PluginCapability::Instrument
    } else if has("note-effect") {
        PluginCapability::MidiEffect
    } else {
        PluginCapability::Effect
    }
}

/// Sanitized, fixed text for a failure code reported by the scanner child.
fn failure_reason(code: &str) -> &'static str {
    match ClapScanFailure::from_code(code) {
        Some(ClapScanFailure::NotLoadable) => "file is not a loadable CLAP plug-in",
        Some(ClapScanFailure::EntryInitFailed) => "plug-in entry point failed to initialize",
        Some(ClapScanFailure::IncompatibleVersion) => {
            "plug-in requires an unsupported CLAP version"
        }
        Some(ClapScanFailure::MissingFactory) => "plug-in exports no plug-in factory",
        Some(ClapScanFailure::InvalidDescriptorId) => {
            "plug-in descriptor id is blank or not valid UTF-8"
        }
        None => "plugin scanner could not inspect this file",
    }
}

/// What the scanner child read from one CLAP file.
#[derive(Clone, Debug, Default)]
pub struct ClapFileScan {
    /// Descriptors with a valid id.
    pub descriptors: Vec<PluginDescriptor>,
    /// Fixed reason for each descriptor the child had to refuse.
    pub rejected: Vec<&'static str>,
}

/// Reads the descriptors of one CLAP file in an isolated scanner child.
///
/// A crash is [`Vst3ScanError::Crashed`], a hang [`Vst3ScanError::TimedOut`] and
/// a file the child could not load [`Vst3ScanError::Clap`]. A file that loads but
/// holds some unusable descriptors still returns the usable ones.
pub fn scan_clap_isolated(
    scanner_executable: &Path,
    path: &Path,
    timeout: Duration,
) -> Result<ClapFileScan, Vst3ScanError> {
    let response = run_isolated_scanner(
        scanner_executable,
        &["--clap"],
        std::slice::from_ref(&path.to_path_buf()),
        timeout,
    )?;
    if response.plugins.is_empty()
        && let Some(code) = response.failures.first()
    {
        return Err(Vst3ScanError::Clap(failure_reason(code)));
    }
    let rejected = response
        .failures
        .iter()
        .map(|code| failure_reason(code))
        .collect();
    let descriptors = response
        .plugins
        .into_iter()
        .map(|plugin| PluginDescriptor {
            plugin_id: PluginId {
                backend: BackendKind::Clap,
                id: plugin.id,
            },
            name: plugin.name,
            stereo_audio_effect: plugin.capability != PluginCapability::MidiEffect,
            capability: plugin.capability,
            bundle_path: plugin.bundle_path,
        })
        .collect();
    Ok(ClapFileScan {
        descriptors,
        rejected,
    })
}

/// Picks one descriptor per id: the one in the file that comes first in
/// `search_order`. A descriptor whose file is not listed ranks last, and ties keep
/// their incoming order, so the choice is deterministic.
///
/// This is the only place that resolves duplicate ids. It sees the same
/// `(id, bundle_path, name, capability)` rows whether they were just read from the
/// scanner or restored from the scan cache, so both give the same winner.
pub fn select_clap_descriptors(
    mut candidates: Vec<PluginDescriptor>,
    search_order: &[PathBuf],
) -> Vec<PluginDescriptor> {
    let rank: HashMap<&PathBuf, usize> = search_order
        .iter()
        .enumerate()
        .map(|(index, file)| (file, index))
        .collect();
    candidates.sort_by_key(|candidate| {
        candidate
            .bundle_path
            .as_ref()
            .and_then(|path| rank.get(path))
            .copied()
            .unwrap_or(usize::MAX)
    });
    let mut seen = BTreeSet::new();
    candidates.retain(|candidate| seen.insert(candidate.plugin_id.id.clone()));
    candidates
}

/// A local external CLAP load target. Never persist the path in a project.
#[derive(Debug, PartialEq, Eq)]
pub struct ClapTarget {
    /// Bundle root or shared library from local discovery.
    pub bundle_path: PathBuf,
    /// Exact factory descriptor id, without the catalog prefix.
    pub id: String,
}

/// Test processors and retired built-in aliases are not external CLAP targets.
pub fn is_reserved_clap_id(id: &str) -> bool {
    matches!(
        id,
        "float.eq" | "float.comp" | "dev.floatdaw.self-eq" | "dev.floatdaw.self-comp"
    )
}

fn search_directories(additional_paths: &[PathBuf]) -> Vec<PathBuf> {
    clap_search_directories(
        PluginHostOs::current(),
        &ClapSearchEnvironment::from_process(),
        additional_paths,
    )
}

/// Resolve a raw id from the local scan cache, off the audio thread. Retry after
/// discovery if the selected file has changed or has not been scanned yet.
pub fn resolve_clap_target(id: &str, additional_paths: &[PathBuf]) -> Option<ClapTarget> {
    resolve_clap_target_in(id, &search_directories(additional_paths), &clap_cache_dir())
}

/// Like [`resolve_clap_target`], with explicit search roots and CLAP cache.
/// Only local candidates supply paths; neither the id nor a cached path can add one.
pub fn resolve_clap_target_in(
    id: &str,
    directories: &[PathBuf],
    cache_directory: &Path,
) -> Option<ClapTarget> {
    let selected = resolve_clap_descriptor_in(id, directories, cache_directory)?;
    Some(ClapTarget {
        bundle_path: selected.bundle_path?,
        id: selected.plugin_id.id,
    })
}

/// The exact verified winner, including its scanned role for preflight validation.
pub fn resolve_clap_descriptor_in(
    id: &str,
    directories: &[PathBuf],
    cache_directory: &Path,
) -> Option<PluginDescriptor> {
    if is_reserved_clap_id(id) || id.trim().is_empty() {
        return None;
    }
    let files = collect_clap_files(directories, None)?;
    let mut cache = load_cache(cache_directory);
    let mut candidates = Vec::new();
    for file in &files {
        let Some(entry) = cache.entries.get_mut(file.to_string_lossy().as_ref()) else {
            continue;
        };
        if let Some(candidate) = entry
            .descriptors
            .iter()
            .find(|d| {
                d.plugin_id.backend == BackendKind::Clap
                    && d.plugin_id.id == id
                    && d.bundle_path.as_ref() == Some(file)
            })
            .cloned()
            && let Some(fingerprint) = super::file_mtime_and_hash(file)
            && entry.matches_and_migrate(&fingerprint)
        {
            candidates.push(candidate);
        }
    }
    select_clap_descriptors(candidates, &files)
        .into_iter()
        .next()
}

impl ClapBackend {
    /// Discovers installed CLAP plug-ins: `additional_paths`, `CLAP_PATH`, then the
    /// standard directories. One entry per descriptor id; failures are returned
    /// beside the plug-ins instead of stopping the scan.
    pub fn scan_catalog(
        &self,
        additional_paths: &[PathBuf],
        budget: Duration,
    ) -> ClapCatalogReport {
        let directories = search_directories(additional_paths);
        self.scan_directories(
            &directories,
            &discover_scanner_binary(),
            &clap_cache_dir(),
            budget,
        )
    }

    /// Scans exactly `directories` with an explicit scanner and cache directory.
    pub fn scan_directories(
        &self,
        directories: &[PathBuf],
        scanner: &Path,
        cache_directory: &Path,
        budget: Duration,
    ) -> ClapCatalogReport {
        let started = Instant::now();
        let deadline = started.checked_add(budget).unwrap_or(started);
        let Some(files) = collect_clap_files(directories, Some(deadline)) else {
            return ClapCatalogReport {
                timed_out: true,
                uninspected: 1,
                failures: vec![PluginScanFailure {
                    bundle: directories.first().cloned().unwrap_or_default(),
                    reason: "scan deadline exceeded during bundle discovery".into(),
                }],
                ..Default::default()
            };
        };
        let search_order = files.clone();
        let partially_rejected = RefCell::new(Vec::<(PathBuf, Vec<&'static str>)>::new());
        let mut report = scan_catalog_candidates(
            files,
            cache_directory,
            deadline,
            Instant::now,
            |paths, timeout| {
                let scan = scan_clap_isolated(scanner, &paths[0], timeout.min(PER_FILE_TIMEOUT))?;
                if scan.descriptors.is_empty()
                    && let Some(reason) = scan.rejected.first()
                {
                    return Err(Vst3ScanError::Clap(reason));
                }
                if !scan.rejected.is_empty() {
                    partially_rejected
                        .borrow_mut()
                        .push((paths[0].clone(), scan.rejected));
                }
                Ok(scan.descriptors)
            },
        );
        // A file with refused descriptors must be reported on every scan, so it is
        // not left in the cache where a later scan would restore it without them.
        let partially_rejected = partially_rejected.into_inner();
        if !partially_rejected.is_empty() {
            let mut cache = load_cache(cache_directory);
            for (path, mut reasons) in partially_rejected {
                // One failure per file and reason, however many descriptors share it.
                reasons.dedup();
                cache.entries.remove(path.to_string_lossy().as_ref());
                report
                    .failures
                    .extend(reasons.into_iter().map(|reason| PluginScanFailure {
                        bundle: path.clone(),
                        reason: reason.to_owned(),
                    }));
            }
            save_cache(cache_directory, &cache);
        }
        // Candidate scanning visits files in sorted order; the winner of a duplicate
        // descriptor id is decided by search order.
        report.plugins = select_clap_descriptors(report.plugins, &search_order);
        report
    }
}

/// Outcome of one CLAP discovery pass; same shape as the VST3 report.
pub type ClapCatalogReport = Vst3CatalogReport;

/// Where verified CLAP scans and crash fingerprints live: a directory of their
/// own inside the VST3 cache directory, so VST3 lookups never see `.clap` paths.
pub fn clap_cache_dir() -> PathBuf {
    cache_dir().join("clap-scan")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    #[test]
    fn standard_directories_follow_the_clap_specification_per_os() {
        let env = ClapSearchEnvironment {
            home: Some(PathBuf::from("/home/u")),
            clap_path: None,
            common_program_files: Some(PathBuf::from("C:/Program Files/Common Files")),
            local_app_data: Some(PathBuf::from("C:/Users/u/AppData/Local")),
        };
        assert_eq!(
            clap_standard_directories(PluginHostOs::Linux, &env),
            [
                PathBuf::from("/home/u/.clap"),
                PathBuf::from("/usr/lib/clap")
            ]
        );
        assert_eq!(
            clap_standard_directories(PluginHostOs::Macos, &env),
            [
                PathBuf::from("/home/u/Library/Audio/Plug-Ins/CLAP"),
                PathBuf::from("/Library/Audio/Plug-Ins/CLAP")
            ]
        );
        assert_eq!(
            clap_standard_directories(PluginHostOs::Windows, &env),
            [
                PathBuf::from("C:/Users/u/AppData/Local")
                    .join("Programs")
                    .join("Common")
                    .join("CLAP"),
                PathBuf::from("C:/Program Files/Common Files").join("CLAP")
            ]
        );
        // Without a home directory only the system-wide directory remains.
        assert_eq!(
            clap_standard_directories(PluginHostOs::Linux, &ClapSearchEnvironment::default()),
            [PathBuf::from("/usr/lib/clap")]
        );
    }

    #[test]
    fn clap_path_extends_the_standard_directories_and_repeats_collapse() {
        let configured =
            std::env::join_paths(["/opt/a", "/opt/b", "/usr/lib/clap", "/opt/a"]).unwrap();
        let env = ClapSearchEnvironment {
            home: Some(PathBuf::from("/home/u")),
            clap_path: Some(configured),
            ..Default::default()
        };
        let directories =
            clap_search_directories(PluginHostOs::Linux, &env, &[PathBuf::from("/extra")]);
        assert_eq!(
            directories,
            [
                "/extra",
                "/opt/a",
                "/opt/b",
                "/usr/lib/clap",
                "/home/u/.clap"
            ]
            .map(PathBuf::from)
        );
    }

    #[test]
    fn features_pick_the_capability_and_unmatched_plugins_are_effects() {
        let features = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            clap_capability(&features(&["instrument", "synthesizer"])),
            PluginCapability::Instrument
        );
        assert_eq!(
            clap_capability(&features(&["audio-effect", "equalizer"])),
            PluginCapability::Effect
        );
        assert_eq!(
            clap_capability(&features(&["note-effect"])),
            PluginCapability::MidiEffect
        );
        assert_eq!(
            clap_capability(&features(&["audio-effect", "instrument"])),
            PluginCapability::Instrument
        );
        assert_eq!(
            clap_capability(&features(&["analyzer"])),
            PluginCapability::Effect
        );
        assert_eq!(clap_capability(&[]), PluginCapability::Effect);
    }

    #[test]
    fn walk_finds_nested_clap_files_in_a_stable_order_and_ignores_the_rest() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("b.clap"));
        write(&root.path().join("vendor/deep/a.CLAP"));
        write(&root.path().join("a.clap"));
        write(&root.path().join("readme.txt"));
        write(&root.path().join("other.vst3"));
        let found = collect_clap_files(&[root.path().to_path_buf()], None).unwrap();
        assert_eq!(
            found,
            [
                root.path().join("a.clap"),
                root.path().join("b.clap"),
                root.path().join("vendor/deep/a.CLAP")
            ]
        );
    }

    #[test]
    fn missing_and_empty_directories_give_an_empty_list_not_an_error() {
        let root = tempfile::tempdir().unwrap();
        let empty = root.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let found = collect_clap_files(
            &[
                root.path().join("absent"),
                empty,
                root.path().join("a-file"),
            ],
            None,
        );
        assert_eq!(found, Some(Vec::new()));
        assert_eq!(collect_clap_files(&[], None), Some(Vec::new()));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_reached_by_symlink_or_overlapping_paths_is_listed_once_at_its_first_path() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("real/one.clap"));
        std::os::unix::fs::symlink(
            root.path().join("real/one.clap"),
            root.path().join("link.clap"),
        )
        .unwrap();
        std::os::unix::fs::symlink(root.path().join("real"), root.path().join("alias")).unwrap();
        let directories = [
            root.path().join("real"),
            root.path().to_path_buf(),
            root.path().join("real"),
        ];
        let found = collect_clap_files(&directories, None).unwrap();
        assert_eq!(found, [root.path().join("real/one.clap")]);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_loop_terminates_and_a_broken_link_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("sub/x.clap"));
        std::os::unix::fs::symlink(root.path(), root.path().join("sub/loop")).unwrap();
        std::os::unix::fs::symlink(root.path().join("nowhere"), root.path().join("broken.clap"))
            .unwrap();
        let found = collect_clap_files(&[root.path().to_path_buf()], None).unwrap();
        assert_eq!(found, [root.path().join("sub/x.clap")]);
    }

    #[test]
    fn an_expired_deadline_reports_incomplete_discovery() {
        let root = tempfile::tempdir().unwrap();
        write(&root.path().join("a.clap"));
        let past = Instant::now();
        assert_eq!(
            collect_clap_files(&[root.path().to_path_buf()], Some(past)),
            None
        );
    }

    #[test]
    fn duplicate_ids_pick_the_file_first_in_search_order_not_in_path_order() {
        let descriptor = |id: &str, file: &str, name: &str| PluginDescriptor {
            plugin_id: PluginId {
                backend: BackendKind::Clap,
                id: id.to_owned(),
            },
            name: name.to_owned(),
            stereo_audio_effect: true,
            capability: PluginCapability::Effect,
            bundle_path: Some(PathBuf::from(file)),
        };
        // Candidates arrive in path order (`/a` before `/z`), as the scan cache yields them.
        let candidates = vec![
            descriptor("same.id", "/a/one.clap", "from a"),
            descriptor("other.id", "/a/one.clap", "other"),
            descriptor("same.id", "/z/two.clap", "from z"),
        ];
        let searched_z_first = [PathBuf::from("/z/two.clap"), PathBuf::from("/a/one.clap")];
        let picked = select_clap_descriptors(candidates.clone(), &searched_z_first);
        let row = |d: &PluginDescriptor| {
            (
                d.plugin_id.id.clone(),
                d.bundle_path.clone().unwrap(),
                d.name.clone(),
            )
        };
        let mut rows: Vec<_> = picked.iter().map(row).collect();
        rows.sort();
        assert_eq!(
            rows,
            [
                (
                    "other.id".to_owned(),
                    PathBuf::from("/a/one.clap"),
                    "other".to_owned()
                ),
                (
                    "same.id".to_owned(),
                    PathBuf::from("/z/two.clap"),
                    "from z".to_owned()
                ),
            ]
        );
        let searched_a_first = [PathBuf::from("/a/one.clap"), PathBuf::from("/z/two.clap")];
        let picked = select_clap_descriptors(candidates, &searched_a_first);
        assert!(
            picked.iter().any(|d| d.name == "from a") && picked.iter().all(|d| d.name != "from z")
        );
    }

    #[test]
    fn scanner_failure_codes_map_to_fixed_user_text() {
        for failure in [
            ClapScanFailure::NotLoadable,
            ClapScanFailure::EntryInitFailed,
            ClapScanFailure::IncompatibleVersion,
            ClapScanFailure::MissingFactory,
            ClapScanFailure::InvalidDescriptorId,
        ] {
            assert_ne!(failure_reason(failure.code()), failure_reason("unknown"));
        }
    }
}
