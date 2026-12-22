//! External CLAP discovery through the real isolated scanner child (ADR-0142).
//!
//! The valid plug-in is `FloatDSP.clap`, built by `cargo build -p float-self-clap`
//! (CI does this before the tests). Broken plug-ins are tiny libraries compiled
//! here, so no test depends on a plug-in installed on the machine.

use std::path::{Path, PathBuf};
use std::time::Duration;

use float_plugin::{BackendKind, ClapBackend, PluginCapability, PluginScanFailure};

const BUDGET: Duration = Duration::from_secs(120);

fn scanner() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_float-vst3-scanner"))
}

/// Finds the self-CLAP cdylib the same way the engine tests do.
fn self_clap_binary() -> PathBuf {
    let file_name = format!(
        "{}float_self_clap{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    let mut sibling = std::env::current_exe().unwrap();
    while sibling
        .file_name()
        .is_some_and(|name| name != "debug" && name != "release")
    {
        sibling.pop();
    }
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::var_os("FLOAT_SELF_CLAP_PATH")
        .map(PathBuf::from)
        .into_iter()
        .chain([
            sibling.join(&file_name),
            workspace.join("target/debug").join(&file_name),
            workspace.join("target/release").join(&file_name),
            workspace.join("dist/FloatDSP.clap"),
        ])
        .find(|path| path.is_file())
        .expect("self CLAP cdylib is missing; run `cargo build -p float-self-clap` or set FLOAT_SELF_CLAP_PATH")
}

fn install_self_clap(directory: &Path) -> PathBuf {
    std::fs::create_dir_all(directory).unwrap();
    let target = directory.join("FloatDSP.clap");
    std::fs::copy(self_clap_binary(), &target).unwrap();
    target
}

fn cache_dir(root: &Path) -> PathBuf {
    root.join("cache")
}

fn scan(directories: &[PathBuf], root: &Path) -> float_plugin::ClapCatalogReport {
    ClapBackend.scan_directories(directories, scanner(), &cache_dir(root), BUDGET)
}

fn ids(report: &float_plugin::ClapCatalogReport) -> Vec<&str> {
    let mut ids: Vec<&str> = report
        .plugins
        .iter()
        .map(|plugin| plugin.plugin_id.id.as_str())
        .collect();
    ids.sort_unstable();
    ids
}

fn failure_for<'a>(
    report: &'a float_plugin::ClapCatalogReport,
    file: &str,
) -> &'a PluginScanFailure {
    report
        .failures
        .iter()
        .find(|failure| failure.bundle.file_name().is_some_and(|name| name == file))
        .unwrap_or_else(|| panic!("no failure recorded for {file}: {:?}", report.failures))
}

const FIXTURE: &str = r#"
use std::ffi::{c_char, c_void};
const MODE: &str = "MODE_PLACEHOLDER";
#[repr(C)]
pub struct Version { major: u32, minor: u32, revision: u32 }
#[repr(C)]
pub struct Entry {
    clap_version: Version,
    init: extern "C" fn(*const c_char) -> bool,
    deinit: extern "C" fn(),
    get_factory: extern "C" fn(*const c_char) -> *const c_void,
}
unsafe impl Sync for Entry {}
#[cfg(unix)]
unsafe extern "C" { fn raise(signal: i32) -> i32; }
extern "C" fn init(_: *const c_char) -> bool {
    match MODE {
        "init_false" => return false,
        "crash" => {
            #[cfg(unix)]
            unsafe { raise(9); }
            std::process::exit(7);
        }
        "hang" => loop { std::thread::sleep(std::time::Duration::from_secs(60)); },
        _ => {}
    }
    true
}
extern "C" fn deinit() {}
extern "C" fn get_factory(_: *const c_char) -> *const c_void { std::ptr::null() }
#[unsafe(no_mangle)]
pub static clap_entry: Entry = Entry {
    clap_version: Version { major: 1, minor: 2, revision: 0 },
    init, deinit, get_factory,
};
"#;

/// Metadata-only factory with test-specific descriptor ids; no audio instance.
const DESCRIPTOR_FIXTURE: &str = r#"
use std::ffi::{c_char, c_void};
#[repr(C)]
pub struct Version { major: u32, minor: u32, revision: u32 }
#[repr(C)]
pub struct Descriptor {
    clap_version: Version,
    id: *const c_char, name: *const c_char, vendor: *const c_char, url: *const c_char,
    manual_url: *const c_char, support_url: *const c_char, version: *const c_char,
    description: *const c_char, features: *const *const c_char,
}
unsafe impl Sync for Descriptor {}
pub struct Features([*const c_char; 1]);
unsafe impl Sync for Features {}
static FEATURES: Features = Features([std::ptr::null()]);
const fn descriptor(id: &'static [u8]) -> Descriptor {
    let text = b"x\0".as_ptr() as *const c_char;
    Descriptor {
        clap_version: Version { major: 1, minor: 2, revision: 0 },
        id: id.as_ptr() as *const c_char, name: text, vendor: text, url: text,
        manual_url: text, support_url: text, version: text, description: text,
        features: FEATURES.0.as_ptr(),
    }
}
DESCRIPTORS_PLACEHOLDER
#[repr(C)]
pub struct Factory {
    get_plugin_count: extern "C" fn(*const Factory) -> u32,
    get_plugin_descriptor: extern "C" fn(*const Factory, u32) -> *const Descriptor,
    create_plugin: extern "C" fn(*const Factory, *const c_void, *const c_char) -> *const c_void,
}
unsafe impl Sync for Factory {}
extern "C" fn count(_: *const Factory) -> u32 { DESCRIPTORS.len() as u32 }
extern "C" fn at(_: *const Factory, index: u32) -> *const Descriptor {
    DESCRIPTORS.get(index as usize).map_or(std::ptr::null(), |d| d as *const Descriptor)
}
extern "C" fn create(_: *const Factory, _: *const c_void, _: *const c_char) -> *const c_void {
    std::ptr::null()
}
static FACTORY: Factory = Factory { get_plugin_count: count, get_plugin_descriptor: at, create_plugin: create };
#[repr(C)]
pub struct Entry {
    clap_version: Version,
    init: extern "C" fn(*const c_char) -> bool,
    deinit: extern "C" fn(),
    get_factory: extern "C" fn(*const c_char) -> *const c_void,
}
unsafe impl Sync for Entry {}
extern "C" fn init(_: *const c_char) -> bool { true }
extern "C" fn deinit() {}
extern "C" fn get_factory(id: *const c_char) -> *const c_void {
    let wanted = unsafe { std::ffi::CStr::from_ptr(id) };
    if wanted.to_bytes() == b"clap.plugin-factory" {
        &FACTORY as *const Factory as *const c_void
    } else {
        std::ptr::null()
    }
}
#[unsafe(no_mangle)]
pub static clap_entry: Entry = Entry {
    clap_version: Version { major: 1, minor: 2, revision: 0 },
    init, deinit, get_factory,
};
"#;

/// Compiles a test library for `mode`; `no_entry` omits `clap_entry`.
fn build_fixture(directory: &Path, mode: &str) -> PathBuf {
    let source = if mode == "no_entry" {
        "pub fn unrelated() {}".to_owned()
    } else if matches!(mode, "bad_ids" | "external" | "reserved") {
        let ids: &[&str] = match mode {
            "external" => &["com.example.Gain:1", "com.example.second"],
            "reserved" => &[
                "float.eq",
                "float.comp",
                "dev.floatdaw.self-eq",
                "dev.floatdaw.self-comp",
            ],
            _ => &[
                "com.example.ok",
                r"bad.\xff\xfe",
                "   ",
                "com.example.second",
            ],
        };
        let rows = ids
            .iter()
            .map(|id| format!(r#"descriptor(b"{id}\0"),"#))
            .collect::<String>();
        DESCRIPTOR_FIXTURE.replace(
            "DESCRIPTORS_PLACEHOLDER",
            &format!(
                "static DESCRIPTORS: [Descriptor; {}] = [{rows}];",
                ids.len()
            ),
        )
    } else {
        FIXTURE.replace("MODE_PLACEHOLDER", mode)
    };
    let source_dir = directory.join("src");
    std::fs::create_dir_all(&source_dir).unwrap();
    let source_path = source_dir.join(format!("{mode}.rs"));
    std::fs::write(&source_path, source).unwrap();
    let output = directory.join(format!("{mode}.clap"));
    let status =
        std::process::Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
            .args([
                "--edition",
                "2024",
                "--crate-type",
                "cdylib",
                "--crate-name",
            ])
            .arg(format!("fixture_{mode}"))
            .arg("-o")
            .arg(&output)
            .arg(&source_path)
            .status()
            .expect("rustc is required to build the broken-plug-in fixtures");
    assert!(status.success(), "fixture {mode} did not compile");
    output
}

#[test]
fn external_target_uses_search_order_across_cache_reload_and_file_changes() {
    let root = tempfile::tempdir().unwrap();
    let dirs = [root.path().join("z"), root.path().join("a")];
    let first = build_fixture(&dirs[0], "external");
    std::fs::create_dir(&dirs[1]).unwrap();
    let second = dirs[1].join("external.clap");
    std::fs::copy(&first, &second).unwrap();
    let cache = cache_dir(root.path());
    let (fresh, restored) = fresh_and_restored(&dirs, &cache);
    assert_eq!(fresh, restored);
    assert_eq!(fresh.len(), 2);
    assert!(fresh.iter().all(|(_, path)| path == &first));

    // No scanner is available after restart: only verified cache entries can win.
    let resolve = |id| float_plugin::resolve_clap_target_in(id, &dirs, &cache);
    for id in ["com.example.Gain:1", "com.example.second"] {
        let target = resolve(id).unwrap();
        assert_eq!(target.bundle_path, first);
        assert_eq!(target.id, id);
    }
    assert!(resolve("com.example.gain:1").is_none());
    assert!(resolve("external").is_none());
    assert!(resolve(first.to_str().unwrap()).is_none());
    std::fs::remove_file(&second).unwrap();
    std::fs::write(&first, b"replacement").unwrap();
    assert!(resolve("com.example.second").is_none());
    std::fs::remove_file(&first).unwrap();
    assert!(resolve("com.example.Gain:1").is_none());
}

#[test]
fn external_target_excludes_reserved_ids_even_in_verified_cache() {
    let root = tempfile::tempdir().unwrap();
    let dirs = [root.path().join("plugins")];
    build_fixture(&dirs[0], "reserved");
    let report = scan(&dirs, root.path());
    assert_eq!(report.plugins.len(), 4);
    for id in ids(&report) {
        assert!(float_plugin::resolve_clap_target_in(id, &dirs, &cache_dir(root.path())).is_none());
    }
}

#[test]
fn floatdsp_clap_is_discovered_with_every_descriptor_as_a_separate_entry() {
    let root = tempfile::tempdir().unwrap();
    let installed = install_self_clap(&root.path().join("clap/vendor"));
    let report = scan(&[root.path().join("clap")], root.path());
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(
        ids(&report),
        ["dev.floatdaw.self-comp", "dev.floatdaw.self-eq"]
    );
    for plugin in &report.plugins {
        assert_eq!(plugin.plugin_id.backend, BackendKind::Clap);
        assert_eq!(plugin.capability, PluginCapability::Effect);
        assert!(plugin.stereo_audio_effect);
        assert!(!plugin.name.is_empty());
        assert_eq!(plugin.bundle_path.as_deref(), Some(installed.as_path()));
    }
    assert!(report.discovery_complete && !report.timed_out && report.uninspected == 0);
}

#[test]
fn a_second_scan_reuses_the_verified_result_instead_of_loading_the_file_again() {
    let root = tempfile::tempdir().unwrap();
    install_self_clap(&root.path().join("clap"));
    let directories = [root.path().join("clap")];
    let first = scan(&directories, root.path());
    assert_eq!(first.plugins.len(), 2);
    // A scanner that cannot run proves the second answer came from the cache.
    let second = ClapBackend.scan_directories(
        &directories,
        &root.path().join("no-such-scanner"),
        &cache_dir(root.path()),
        BUDGET,
    );
    assert_eq!(ids(&second), ids(&first));
    assert!(second.failures.is_empty());
}

/// Scans fresh, then again from the cache alone (the scanner path is invalid), and
/// returns both outcomes' `(id, bundle_path)` rows sorted by id.
/// `(descriptor id, file it came from)` rows.
type Rows = Vec<(String, PathBuf)>;

fn fresh_and_restored(directories: &[PathBuf], cache: &Path) -> (Rows, Rows) {
    let rows = |report: &float_plugin::ClapCatalogReport| {
        let mut rows: Vec<_> = report
            .plugins
            .iter()
            .map(|plugin| {
                (
                    plugin.plugin_id.id.clone(),
                    plugin.bundle_path.clone().unwrap(),
                )
            })
            .collect();
        rows.sort();
        rows
    };
    let fresh = ClapBackend.scan_directories(directories, scanner(), cache, BUDGET);
    assert!(fresh.failures.is_empty(), "{:?}", fresh.failures);
    let restored =
        ClapBackend.scan_directories(directories, &cache.join("no-such-scanner"), cache, BUDGET);
    assert!(restored.failures.is_empty(), "{:?}", restored.failures);
    (rows(&fresh), rows(&restored))
}

#[test]
fn the_same_descriptor_id_in_two_files_resolves_to_the_first_in_search_order_fresh_and_cached() {
    let root = tempfile::tempdir().unwrap();
    // Search order and lexicographic path order disagree: `zdir` is searched first
    // but `adir/...` sorts first, so a sort by path would pick the wrong file.
    let searched_first = install_self_clap(&root.path().join("zdir"));
    let searched_second = install_self_clap(&root.path().join("adir"));
    assert!(searched_second < searched_first);
    let zdir = root.path().join("zdir");
    let adir = root.path().join("adir");

    let (fresh, restored) =
        fresh_and_restored(&[zdir.clone(), adir.clone()], &root.path().join("c1"));
    assert_eq!(fresh.len(), 2, "one entry per descriptor id");
    assert!(fresh.iter().all(|(_, path)| *path == searched_first));
    assert_eq!(fresh, restored, "cache restore must pick the same files");

    let (fresh, restored) = fresh_and_restored(&[adir, zdir], &root.path().join("c2"));
    assert_eq!(fresh.len(), 2);
    assert!(fresh.iter().all(|(_, path)| *path == searched_second));
    assert_eq!(fresh, restored);
}

#[cfg(unix)]
#[test]
fn one_file_reached_through_a_symlink_and_overlapping_paths_counts_once() {
    let root = tempfile::tempdir().unwrap();
    let real = install_self_clap(&root.path().join("real"));
    std::os::unix::fs::symlink(&real, root.path().join("alias.clap")).unwrap();
    let report = scan(
        &[root.path().to_path_buf(), root.path().join("real")],
        root.path(),
    );
    assert_eq!(
        ids(&report),
        ["dev.floatdaw.self-comp", "dev.floatdaw.self-eq"]
    );
    assert!(report.failures.is_empty(), "{:?}", report.failures);
}

#[test]
fn absent_and_empty_search_paths_give_an_empty_result_without_failures() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir(root.path().join("empty")).unwrap();
    let report = scan(
        &[
            root.path().join("does-not-exist"),
            root.path().join("empty"),
        ],
        root.path(),
    );
    assert!(report.plugins.is_empty() && report.failures.is_empty());
    assert!(!report.timed_out);
    assert!(scan(&[], root.path()).plugins.is_empty());
}

#[test]
fn broken_files_are_recorded_as_failures_and_never_stop_the_scan() {
    let root = tempfile::tempdir().unwrap();
    let clap = root.path().join("clap");
    install_self_clap(&clap);
    std::fs::write(clap.join("text.clap"), b"this is not a CLAP plug-in").unwrap();
    std::fs::write(clap.join("empty.clap"), b"").unwrap();
    let build = root.path().join("build");
    for mode in ["no_entry", "init_false", "no_factory", "crash"] {
        std::fs::copy(
            build_fixture(&build, mode),
            clap.join(format!("{mode}.clap")),
        )
        .unwrap();
    }

    let report = scan(std::slice::from_ref(&clap), root.path());

    assert_eq!(
        ids(&report),
        ["dev.floatdaw.self-comp", "dev.floatdaw.self-eq"],
        "the valid plug-in still appears"
    );
    let reason = |file| failure_for(&report, file).reason.as_str();
    assert_eq!(reason("text.clap"), "file is not a loadable CLAP plug-in");
    assert_eq!(reason("empty.clap"), "file is not a loadable CLAP plug-in");
    assert_eq!(
        reason("no_entry.clap"),
        "file is not a loadable CLAP plug-in"
    );
    assert_eq!(
        reason("init_false.clap"),
        "plug-in entry point failed to initialize"
    );
    assert_eq!(
        reason("no_factory.clap"),
        "plug-in exports no plug-in factory"
    );
    assert_eq!(
        reason("crash.clap"),
        "plugin scanner terminated unexpectedly"
    );
    assert_eq!(report.failures.len(), 6, "{:?}", report.failures);

    // The crashing file is fingerprinted: the next scan skips it without running it.
    let again = scan(&[clap], root.path());
    assert_eq!(again.plugins.len(), 2);
    assert_eq!(
        failure_for(&again, "crash.clap").reason,
        "bundle skipped after a previous scanner crash"
    );
}

#[test]
fn a_hanging_plugin_times_out_as_one_failure_and_the_rest_are_returned() {
    let root = tempfile::tempdir().unwrap();
    let clap = root.path().join("clap");
    install_self_clap(&clap);
    let hang = build_fixture(&root.path().join("build"), "hang");
    std::fs::copy(hang, clap.join("hang.clap")).unwrap();
    let started = std::time::Instant::now();
    let report = scan(&[clap], root.path());
    assert_eq!(report.plugins.len(), 2);
    assert_eq!(
        failure_for(&report, "hang.clap").reason,
        "plugin scanner timed out"
    );
    assert_eq!(report.failures.len(), 1);
    assert!(
        started.elapsed() < Duration::from_secs(60),
        "the hang must be bounded by the per-file timeout"
    );
}

#[test]
fn the_scanner_reads_only_the_file_type_it_was_asked_for() {
    use std::io::Write;
    let run = |args: &[&str], path: &Path| {
        let mut child = std::process::Command::new(scanner())
            .args(args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let request = serde_json::json!({ "paths": [path] }).to_string();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let root = tempfile::tempdir().unwrap();
    let clap = install_self_clap(root.path());
    let default_mode = run(&[], &clap);
    assert_eq!(default_mode["plugins"].as_array().unwrap().len(), 0);
    assert_eq!(default_mode["failures"].as_array().unwrap().len(), 0);
    let clap_mode = run(&["--clap"], &clap);
    assert_eq!(clap_mode["plugins"].as_array().unwrap().len(), 2);
}

#[test]
fn descriptors_with_unusable_ids_fail_individually_while_the_others_are_returned() {
    let root = tempfile::tempdir().unwrap();
    let clap = root.path().join("clap");
    std::fs::create_dir_all(&clap).unwrap();
    std::fs::copy(
        build_fixture(&root.path().join("build"), "bad_ids"),
        clap.join("bad_ids.clap"),
    )
    .unwrap();
    for pass in ["fresh", "second"] {
        let report = scan(std::slice::from_ref(&clap), root.path());
        assert_eq!(
            ids(&report),
            ["com.example.ok", "com.example.second"],
            "{pass}: the usable descriptors are returned"
        );
        let reasons: Vec<_> = report
            .failures
            .iter()
            .filter(|failure| {
                failure
                    .bundle
                    .file_name()
                    .is_some_and(|name| name == "bad_ids.clap")
            })
            .map(|failure| failure.reason.as_str())
            .collect();
        assert_eq!(
            reasons,
            ["plug-in descriptor id is blank or not valid UTF-8"],
            "{pass}: the refusal is recorded once per file, on every scan"
        );
    }
}

#[test]
fn an_upper_case_extension_is_read_by_the_child_as_well_as_found_by_the_parent() {
    use std::io::Write;
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("plugins");
    std::fs::create_dir_all(&directory).unwrap();
    let upper = directory.join("a.CLAP");
    std::fs::copy(self_clap_binary(), &upper).unwrap();
    // The child itself: a path the parent has already accepted must not be dropped silently.
    let mut child = std::process::Command::new(scanner())
        .arg("--clap")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            serde_json::json!({ "paths": [&upper] })
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let response = serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap();
    assert_eq!(response["plugins"].as_array().unwrap().len(), 2);
    // And the whole path: parent search, child read, result (not an empty cached success).
    let report = scan(&[directory], root.path());
    assert_eq!(
        ids(&report),
        ["dev.floatdaw.self-comp", "dev.floatdaw.self-eq"]
    );
    assert!(report.failures.is_empty(), "{:?}", report.failures);
}
