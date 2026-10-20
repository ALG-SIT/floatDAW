//! Bounded computer input confined to the child-owned plug-in content view.
use serde::{Deserialize, Serialize};

/// One input action. Coordinates are fractions of the captured content view, top-left origin.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PluginEditorInput {
    /// Click once inside the observed content view.
    Click {
        /// Horizontal fraction, in [0, 1).
        x: f64,
        /// Vertical fraction, in [0, 1).
        y: f64,
    },
    /// Drag a control within that same content view.
    Drag {
        /// Starting horizontal fraction.
        x: f64,
        /// Starting vertical fraction.
        y: f64,
        /// Ending horizontal fraction.
        to_x: f64,
        /// Ending vertical fraction.
        to_y: f64,
    },
    /// Insert bounded text into the plug-in's focused control.
    TypeText {
        /// Text, at most 1,024 bytes; NUL is rejected.
        text: String,
    },
    /// Send one navigation key, without system shortcuts.
    KeyPress {
        /// enter, escape, tab, backspace, left, right, up, or down.
        key: String,
    },
}

impl PluginEditorInput {
    /// Rejects out-of-view coordinates, non-finite values, large text and unlisted keys.
    pub fn is_valid(&self) -> bool {
        let point = |x: f64, y: f64| {
            x.is_finite() && y.is_finite() && (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y)
        };
        match self {
            Self::Click { x, y } => point(*x, *y),
            Self::Drag { x, y, to_x, to_y } => point(*x, *y) && point(*to_x, *to_y),
            Self::TypeText { text } => {
                !text.is_empty() && text.len() <= 1024 && !text.contains('\0')
            }
            Self::KeyPress { key } => matches!(
                key.as_str(),
                "enter" | "escape" | "tab" | "backspace" | "left" | "right" | "up" | "down"
            ),
        }
    }
}

pub(crate) fn command(
    action: &str,
    args: &str,
    editor: Option<&super::native_editor::NativeEditor>,
) -> String {
    let Some(editor) = editor.filter(|editor| editor.status().is_some()) else {
        return "error no_editor".into();
    };
    match action {
        "editor_snapshot" => editor
            .snapshot(std::path::Path::new(args))
            .map(|(w, h)| format!("ok {w} {h}"))
            .unwrap_or_else(|_| "error snapshot_unavailable".into()),
        "editor_input" => match serde_json::from_str::<PluginEditorInput>(args) {
            Ok(input) if input.is_valid() => editor
                .input(&input)
                .map(|_| "ok".into())
                .unwrap_or_else(|_| "error input_unavailable".into()),
            _ => "error invalid_input".into(),
        },
        _ => "error invalid_action".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn inputs_cannot_escape_the_content_view_or_send_system_shortcuts() {
        for (x, y) in [
            (-0.1, 0.5),
            (1.0, 0.5),
            (0.5, f64::NAN),
            (f64::INFINITY, 0.0),
        ] {
            assert!(!PluginEditorInput::Click { x, y }.is_valid());
        }
        assert!(PluginEditorInput::Click { x: 0.2, y: 0.8 }.is_valid());
        assert!(
            !PluginEditorInput::KeyPress {
                key: "cmd+q".into()
            }
            .is_valid()
        );
        assert!(
            PluginEditorInput::KeyPress {
                key: "enter".into()
            }
            .is_valid()
        );
        assert!(
            !PluginEditorInput::TypeText {
                text: "a".repeat(1025)
            }
            .is_valid()
        );
        assert!(
            !PluginEditorInput::TypeText {
                text: "a\0b".into()
            }
            .is_valid()
        );
        assert!(
            serde_json::from_value::<PluginEditorInput>(
                serde_json::json!({"action":"click","x":0.5,"y":0.5,"app":"Finder"})
            )
            .is_err()
        );
        assert_eq!(command("editor_input", "{}", None), "error no_editor");
    }
}
