//! The Musical Typing keyboard as its own OS window.
//!
//! Like a generic plug-in editor it is an owned window of the DAW (macOS child
//! window, Windows owner window, Linux transient): it stays above the main
//! window without becoming globally always-on-top, and it is closed with the
//! OS title-bar control. The main window keeps the single note owner and every
//! MIDI command; this window only draws the keyboard and relays input through
//! window-scoped events.
//!
//! The window is created once and then only hidden and shown. Closing it with
//! the title-bar control hides it and tells the main window, so a quick
//! close/reopen never races a destroy of the same label.

use tauri::{Emitter, Manager};

pub(crate) const LABEL: &str = "musical-typing";
/// Emitted to the main window when the user closed this window from the OS.
pub(crate) const CLOSED_EVENT: &str = "float://musical-typing/closed";
/// Emitted to the main window: one input from this window.
pub(crate) const INPUT_EVENT: &str = "float://musical-typing/input";
/// Emitted to this window: what the keyboard should draw.
pub(crate) const STATE_EVENT: &str = "float://musical-typing/state";

pub(crate) fn authorize(window_label: &str) -> Result<(), String> {
    if window_label == "main" {
        Ok(())
    } else {
        Err("Musical Typing is controlled by the main window".into())
    }
}

pub(crate) fn authorize_input(window_label: &str) -> Result<(), String> {
    if window_label == LABEL {
        Ok(())
    } else {
        Err("only the Musical Typing window relays its input".into())
    }
}

/// One input relayed from the keyboard window. The main window owns the notes
/// and applies it exactly as if the input had happened in its own window.
#[derive(Debug, Clone, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum TypingInput {
    /// The window is listening and needs the current state.
    Ready,
    /// The window lost the keyboard: release everything it was holding.
    Blur,
    Key {
        down: bool,
        key: String,
        code: String,
        repeat: bool,
        meta: bool,
        ctrl: bool,
        alt: bool,
        shift: bool,
    },
    Press {
        key: String,
    },
    Release {
        key: String,
    },
    Octave {
        delta: i8,
    },
    Velocity {
        delta: i8,
    },
    Sustain,
    Arm,
}

impl TypingInput {
    pub(crate) fn validate(&self) -> Result<(), String> {
        let bounded = |text: &str| text.len() <= 32;
        let ok = match self {
            Self::Key { key, code, .. } => bounded(key) && bounded(code),
            Self::Press { key } | Self::Release { key } => bounded(key),
            _ => true,
        };
        if ok {
            Ok(())
        } else {
            Err("Musical Typing input is too long".into())
        }
    }
}

pub(crate) fn relay_input(app: &tauri::AppHandle, input: &TypingInput) -> Result<(), String> {
    input.validate()?;
    app.emit_to("main", INPUT_EVENT, input)
        .map_err(|_| "Musical Typing input could not be delivered".into())
}

pub(crate) fn publish_state(
    app: &tauri::AppHandle,
    state: &serde_json::Value,
) -> Result<(), String> {
    app.emit_to(LABEL, STATE_EVENT, state)
        .map_err(|_| "Musical Typing state could not be delivered".into())
}

pub(crate) fn open(app: &tauri::AppHandle, title: &str) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(LABEL) {
        let _ = window.set_title(title);
        return window
            .show()
            .map_err(|_| "Musical Typing could not be shown".into());
    }
    let theme = crate::appearance::saved_preference(app);
    let make_builder = || {
        tauri::WebviewWindowBuilder::new(
            app,
            LABEL,
            tauri::WebviewUrl::App("index.html?musical-typing=1".into()),
        )
        .title(title)
        .inner_size(640.0, 340.0)
        .min_inner_size(480.0, 300.0)
        // Opening must not take the keyboard away from the DAW window.
        .focused(false)
        .theme(crate::appearance::native_theme(theme))
    };
    // Same ownership as a generic plug-in editor; fall back to an independent
    // window if the main window is unavailable or the platform rejects it.
    let owned = app
        .get_webview_window("main")
        .and_then(|main| make_builder().parent(&main).ok());
    let window = owned
        .unwrap_or_else(make_builder)
        .build()
        .map_err(|_| "Musical Typing could not be opened")?;
    let hidden = window.clone();
    let main_app = app.clone();
    window.on_window_event(move |event| {
        if let tauri::WindowEvent::CloseRequested { api, .. } = event {
            api.prevent_close();
            let _ = hidden.hide();
            let _ = main_app.emit_to("main", CLOSED_EVENT, ());
        }
    });
    Ok(())
}

pub(crate) fn close(app: &tauri::AppHandle) -> Result<(), String> {
    match app.get_webview_window(LABEL) {
        Some(window) => window
            .hide()
            .map_err(|_| "Musical Typing could not be closed".into()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_main_window_opens_or_closes_musical_typing() {
        assert!(authorize("main").is_ok());
        assert!(authorize(LABEL).is_err());
        assert!(authorize("plugin-editor-x").is_err());
    }

    #[test]
    fn only_the_musical_typing_window_relays_input() {
        assert!(authorize_input(LABEL).is_ok());
        assert!(authorize_input("main").is_err());
        assert!(authorize_input("musical-typing-extra").is_err());
    }

    #[test]
    fn input_has_a_fixed_shape_and_bounded_text() {
        let key: TypingInput = serde_json::from_value(serde_json::json!({
            "kind": "key", "down": true, "key": "a", "code": "KeyA",
            "repeat": false, "meta": false, "ctrl": false, "alt": false, "shift": false
        }))
        .unwrap();
        assert!(key.validate().is_ok());
        assert!(
            serde_json::from_value::<TypingInput>(serde_json::json!({ "kind": "apply_batch" }))
                .is_err()
        );
        assert!(
            TypingInput::Press {
                key: "x".repeat(33)
            }
            .validate()
            .is_err()
        );
    }
}
