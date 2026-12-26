//! Native window appearance (title bar, window chrome) for the light/dark theme.
//!
//! The web content follows `general.theme` through `theme.ts`; this module keeps
//! the OS-drawn parts of every window in step on macOS, Windows and Linux (GTK).

use crate::settings::ThemePreference;
use tauri::Manager;

/// Maps the preference to the theme Tauri forces on a window; `None` follows the OS.
pub(crate) fn native_theme(preference: ThemePreference) -> Option<tauri::Theme> {
    match preference {
        ThemePreference::System => None,
        ThemePreference::Light => Some(tauri::Theme::Light),
        ThemePreference::Dark => Some(tauri::Theme::Dark),
    }
}

/// Reads the persisted preference; unreadable settings fall back to following the OS.
pub(crate) fn saved_preference<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> ThemePreference {
    crate::config_dir_for_app(app)
        .and_then(|dir| crate::settings::load_settings(&dir.join("settings.json")))
        .map(|settings| settings.general.theme)
        .unwrap_or_default()
}

/// Applies the preference to every open window. Failures are cosmetic and ignored.
pub(crate) fn apply_to_windows<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    preference: ThemePreference,
) {
    let theme = native_theme(preference);
    for window in app.webview_windows().values() {
        let _ = window.set_theme(theme);
    }
    #[cfg(target_os = "linux")]
    {
        let handle = app.clone();
        let _ =
            app.run_on_main_thread(move || crate::linux_header::apply_theme(&handle, preference));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_follows_the_os_and_explicit_choices_force_the_window() {
        assert_eq!(native_theme(ThemePreference::System), None);
        assert_eq!(
            native_theme(ThemePreference::Light),
            Some(tauri::Theme::Light)
        );
        assert_eq!(
            native_theme(ThemePreference::Dark),
            Some(tauri::Theme::Dark)
        );
    }
}
