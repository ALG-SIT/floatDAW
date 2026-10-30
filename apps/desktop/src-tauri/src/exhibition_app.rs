//! Dedicated exhibition window. Its local host owns disposable native DAW workers.

use std::fs::{self, File};
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct Host(Child);

impl Drop for Host {
    fn drop(&mut self) {
        // EOF asks Node to close the DAW and all editors before exiting.
        self.0.stdin.take();
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if self.0.try_wait().ok().flatten().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn frontend_root() -> PathBuf {
    std::env::var_os("FLOAT_EXHIBITION_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join(".."))
}

/// Start the local exhibition host and run a dedicated, unprivileged native window.
pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let root = frontend_root();
    let script = root.join("scripts/exhibition.mjs");
    if !script.is_file() {
        return Err(
            io::Error::other("Exhibition assets are missing; set FLOAT_EXHIBITION_ROOT").into(),
        );
    }
    let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
    let directory = std::env::temp_dir().join(format!("float-exhibition-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&directory)?;
    let ready = directory.join("ready.json");
    let log = File::create(directory.join("host.log"))?;
    let mut command = Command::new("node");
    command
        .arg(script)
        .args([
            "--cloud-consent",
            "--no-open",
            "--native-workers",
            "--app-owned",
            "--port",
        ])
        .arg(port.to_string())
        .arg("--runtime")
        .arg(std::env::current_exe()?)
        .arg("--ready-file")
        .arg(&ready)
        .env("FLOAT_EDITOR_OWNER_PID", std::process::id().to_string())
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW; native WebViews show explicitly.
    }
    let mut host = Host(command.spawn()?);
    let deadline = Instant::now() + Duration::from_secs(45);
    while !ready.is_file() {
        if host.0.try_wait()?.is_some() || Instant::now() > deadline {
            return Err(
                io::Error::other("Exhibition host did not start; inspect its host.log").into(),
            );
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // A plain Wry renderer intentionally has no Tauri globals. Injecting the
    // native immutable IPC bootstrap into its iframe conflicts with the remote
    // projection adapter. Privileged editor windows belong to the DAW worker.
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoop};
    use tao::platform::run_return::EventLoopExtRunReturn;
    let mut event_loop = EventLoop::new();
    let window = tao::window::WindowBuilder::new()
        .with_title("Float DAW Exhibition")
        .with_inner_size(tao::dpi::LogicalSize::new(1440.0, 960.0))
        .with_min_inner_size(tao::dpi::LogicalSize::new(960.0, 640.0))
        .with_maximized(true)
        .build(&event_loop)?;
    let expected_origin = format!("http://127.0.0.1:{port}");
    // A separate WebView2 profile avoids competing environment options with
    // the Tauri worker's detached editors in another process of this same exe.
    let mut web_context = wry::WebContext::new(Some(directory.join("renderer-profile")));
    let builder = wry::WebViewBuilder::new_with_web_context(&mut web_context)
        .with_url(format!("{expected_origin}/exhibition"))
        .with_navigation_handler(move |url| {
            url == "about:blank"
                || tauri::Url::parse(&url)
                    .is_ok_and(|url| url.origin().ascii_serialization() == expected_origin)
        });
    #[cfg(any(windows, target_os = "macos"))]
    let webview = builder.build(&window)?;
    #[cfg(not(any(windows, target_os = "macos")))]
    let webview = {
        use tao::platform::unix::WindowExtUnix;
        use wry::WebViewBuilderExtUnix;
        builder.build_gtk(
            window
                .default_vbox()
                .ok_or_else(|| io::Error::other("Missing exhibition window container"))?,
        )?
    };
    event_loop.run_return(|event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        if matches!(
            event,
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            }
        ) {
            *control_flow = ControlFlow::Exit;
        }
    });
    drop(webview);
    drop(window);
    drop(host);
    Ok(())
}

/// Accept only the loopback host that supplies the worker's generic editor assets.
pub(crate) fn worker_origin(value: &str) -> Result<tauri::Url, String> {
    let url = value
        .parse::<tauri::Url>()
        .map_err(|_| "Invalid exhibition origin")?;
    if url.scheme() != "http"
        || url.host_str() != Some("127.0.0.1")
        || url.port().is_none()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("Exhibition origin must be a loopback HTTP origin".into());
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_assets_require_an_exact_loopback_origin() {
        assert!(worker_origin("http://127.0.0.1:1438").is_ok());
        for url in [
            "https://example.com",
            "http://localhost:1438",
            "http://127.0.0.1:1438/a",
            "http://127.0.0.1:1438/?x=1",
            "http://user@127.0.0.1:1438",
        ] {
            assert!(worker_origin(url).is_err(), "{url}");
        }
    }
}
