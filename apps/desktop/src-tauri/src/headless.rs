//! Headless entry point: the full desktop runtime without a window or Tauri.
//!
//! `float-desktop --headless --project P [--new-project] [--no-audio]` boots exactly the
//! same [`DesktopRuntime`](crate::DesktopRuntime) as the GUI shell, starts the automation
//! RPC server, and blocks until `SIGINT`/`SIGTERM` or an RPC `shutdown` request. No dialog
//! can ever be reached on this path: startup questions are answered by
//! [`NonInteractivePrompter`](crate::boot::NonInteractivePrompter).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::automation::{AutomationConfig, AutomationServer};
use crate::boot::{BootOptions, BootedRuntime, NonInteractivePrompter, boot_runtime};
use crate::events::EventBroadcaster;
use crate::launch::LaunchArgs;
use crate::runtime::AudioMode;

/// Application version recorded in projects created headlessly.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Resolves the settings directory the GUI shell would use (`app_config_dir`).
///
/// Tauri derives it from the bundle identifier; without Tauri we mirror the same location so
/// headless and GUI runs share `settings.json`. `FLOAT_CONFIG_DIR` overrides it for isolated
/// test runs.
pub fn config_dir() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("FLOAT_CONFIG_DIR") {
        return std::path::PathBuf::from(dir);
    }
    let identifier = "com.floatdaw.desktop";
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        if let Some(home) = home {
            return home
                .join("Library")
                .join("Application Support")
                .join(identifier);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(base) = std::env::var_os("XDG_CONFIG_HOME") {
            return std::path::PathBuf::from(base).join(identifier);
        }
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home)
                .join(".config")
                .join(identifier);
        }
    }
    std::env::temp_dir().join(identifier)
}

/// Resolves where single-file projects keep their working copies.
///
/// The location is machine-local (never a roaming profile) and shared by the GUI shell,
/// headless runs and `floatctl`, so all of them resolve the same working copy and session
/// lock for one project file. `FLOAT_WORK_DIR` overrides it for isolated test runs.
pub fn work_root() -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("FLOAT_WORK_DIR") {
        return std::path::PathBuf::from(dir);
    }
    let identifier = "com.floatdaw.desktop";
    #[cfg(windows)]
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        return std::path::PathBuf::from(base)
            .join(identifier)
            .join("working");
    }
    #[cfg(target_os = "macos")]
    if let Some(home) = std::env::var_os("HOME") {
        return std::path::PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join(identifier)
            .join("working");
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(base) = std::env::var_os("XDG_DATA_HOME") {
            return std::path::PathBuf::from(base)
                .join(identifier)
                .join("working");
        }
        if let Some(home) = std::env::var_os("HOME") {
            return std::path::PathBuf::from(home)
                .join(".local")
                .join("share")
                .join(identifier)
                .join("working");
        }
    }
    std::env::temp_dir().join(identifier).join("working")
}

/// Runs the headless runtime until asked to stop. Returns after a clean shutdown.
pub fn run_headless(args: &LaunchArgs) -> Result<(), Box<dyn std::error::Error>> {
    let project_dir = args
        .project
        .clone()
        .ok_or(crate::launch::LaunchArgsError::ProjectRequired)?;
    let options = BootOptions {
        project_dir,
        force_new: args.new_project,
        app_version: APP_VERSION.to_owned(),
        config_dir: config_dir(),
        work_root: work_root(),
        audio: if args.no_audio {
            AudioMode::Null
        } else {
            AudioMode::Device
        },
        // Keep the projectless catalog available to the shared agent API and
        // start the same background discovery pass used by the desktop shell.
        plugin_catalog: Some(crate::plugin_catalog::PluginCatalogManager::default()),
    };
    let prompter = NonInteractivePrompter {
        on_unclean: args.on_unclean,
        on_backup: args.on_backup,
    };
    let BootedRuntime {
        runtime, facade, ..
    } = boot_runtime(&options, &prompter)?;
    let runtime = Arc::new(runtime);

    let events = EventBroadcaster::default();
    runtime
        .agent_adapter
        .set_event_sink(Arc::new(events.clone()));
    runtime.register_background_thread(crate::spawn_event_pump_public(
        events.clone(),
        facade.clone(),
        Arc::clone(&runtime.shutdown_requested),
    ));
    runtime.register_background_thread(crate::spawn_autosave_timer_public(
        facade.clone(),
        Arc::clone(&runtime.shutdown_requested),
    ));

    let server = match AutomationServer::start(
        Arc::clone(&runtime),
        events,
        AutomationConfig::from_launch(args, &facade, options.config_dir.clone()),
    ) {
        Ok(server) => server,
        Err(error) => {
            let _ = runtime.shutdown();
            return Err(error);
        }
    };
    let discovery = server.discovery().clone();
    eprintln!(
        "float-desktop: headless ready project={:?} socket={:?} http={:?}",
        options.project_dir,
        discovery.socket_path,
        discovery.http_url.as_deref().unwrap_or("disabled")
    );
    // Machine-readable readiness line for agents polling stdout.
    println!("{}", serde_json::to_string(&discovery)?);

    let stop = Arc::new(AtomicBool::new(false));
    install_signal_handlers(Arc::clone(&stop));
    while !stop.load(Ordering::Relaxed) && !server.shutdown_requested() {
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!("float-desktop: headless shutting down");
    drop(server);
    runtime.shutdown()?;
    Ok(())
}

fn install_signal_handlers(stop: Arc<AtomicBool>) {
    // Without a Tauri event loop there is nothing to intercept Ctrl-C; a tiny watcher thread
    // on `ctrlc`-style semantics is avoided to keep dependencies flat. Instead the process
    // relies on the default SIGINT disposition (terminate) unless an RPC `shutdown` arrives,
    // and additionally polls a stop file for environments that cannot deliver signals.
    let stop_file = std::env::var_os("FLOAT_HEADLESS_STOP_FILE").map(std::path::PathBuf::from);
    if let Some(path) = stop_file {
        std::thread::Builder::new()
            .name("float-headless-stopfile".to_owned())
            .spawn(move || {
                loop {
                    if path.exists() {
                        stop.store(true, Ordering::Relaxed);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            })
            .ok();
    }
}
