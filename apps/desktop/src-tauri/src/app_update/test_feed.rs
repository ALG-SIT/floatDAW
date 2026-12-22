//! Acceptance builds only (`FLOAT_UPDATE_TEST_FEED=1`): a loopback release feed and a
//! driver that runs the same check, download and apply functions as the settings page.
//! `scripts/bundle.mjs` gives these builds a reserved 90.x version, which
//! `scripts/release_update.mjs` never signs with the release key.

use super::{Source, UpdateError};
use reqwest::Url;
use tauri::Runtime;

pub(super) fn is_loopback(url: &Url) -> bool {
    url.scheme() == "http" && url.host_str() == Some("127.0.0.1")
}

pub(super) fn source() -> Option<Source> {
    let endpoint = std::env::var("FLOAT_UPDATE_TEST_ENDPOINT").ok()?;
    let key = std::env::var("FLOAT_UPDATE_TEST_KEY").ok()?;
    let mut source = Source::parse(super::ENDPOINT, &key)?;
    source.endpoint = Url::parse(&endpoint).ok().filter(is_loopback)?;
    Some(source)
}

/// Waits until the hub or a project is ready, then updates once and logs each step.
pub(crate) fn drive<R: Runtime>(app: &tauri::AppHandle<R>) {
    let Some(log) = std::env::var_os("FLOAT_UPDATE_TEST_LOG") else {
        return;
    };
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let write = |line: String| {
            use std::io::Write;
            if let Ok(mut file) = std::fs::File::options()
                .create(true)
                .append(true)
                .open(&log)
            {
                let _ = writeln!(file, "{line}");
            }
        };
        let current = app.package_info().version.to_string();
        write(format!("started {current}"));
        tokio::time::sleep(std::time::Duration::from_secs(12)).await;
        let result: Result<(), UpdateError> = async {
            let status = super::check(app.clone()).await?;
            let Some(offer) = status.offer else {
                write(format!("{current} is current"));
                return Ok(());
            };
            write(format!("offer {}", offer.version));
            super::download(app.clone()).await?;
            write("verified".into());
            super::apply(app.clone(), offer.version).await?;
            write("applied".into());
            Ok(())
        }
        .await;
        if let Err(error) = result {
            write(format!("error {error:?}"));
        }
    });
}
