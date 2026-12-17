//! Bounded, non-RT control protocol for the child-owned VST3 settings strip.
//! No native pointers, instance IDs, preset IDs, paths or arbitrary commands.
use crate::{MAX_CONTROL_LINE_BYTES, SANDBOX_EDITOR_TIMEOUT, SandboxError, SandboxGainChain};
use serde::{Deserialize, Serialize};

/// A display-only row. The desktop retains the corresponding library ID.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarPreset {
    /// Display name, never a file name to resolve.
    pub name: String,
    /// Factory bank. `None` denotes the user's library.
    pub bank: Option<String>,
}

/// One desktop projection. Tickets expire on every action or state refresh.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EditorBar {
    /// One-use handle for a revision and a displayed set of choices.
    pub ticket: uuid::Uuid,
    /// Enabled, as committed by the project service.
    pub enabled: bool,
    /// Use the same localization as the host's native menus.
    pub japanese: bool,
    /// None follows the system appearance.
    pub dark: Option<bool>,
    /// Last acknowledged preset name, when known.
    pub selected: Option<String>,
    /// Displayed page of sounds.
    pub rows: Vec<BarPreset>,
    /// Previous page exists.
    pub previous: bool,
    /// More rows are available.
    pub more: bool,
    /// The desktop has a saved default for this product.
    pub recall: bool,
    /// Generic failure indicator, never an internal error string.
    pub error: bool,
}

/// Actions accepted from the isolated view, independent of project identity.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BarAction {
    /// Invert the projected bypass state.
    Power {},
    /// Refresh from the beginning or request one adjacent page.
    List {
        /// -1, 0 or 1.
        direction: i8,
    },
    /// Load one of the displayed rows.
    Load {
        /// Zero-based row within this ticket.
        index: u8,
    },
    /// Step relative to the current selection.
    Step {
        /// True advances, false goes backwards.
        forward: bool,
    },
    /// Save a new user sound, never overwrite an existing one.
    Save {
        /// User label only.
        name: String,
        /// Remember this new sound as the product default.
        make_default: bool,
    },
    /// Recall the product default known to the desktop.
    Recall {},
}

/// Only a single in-flight request is allowed for a projection.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BarRequest {
    /// Must match the exact projected revision, session and choices.
    pub ticket: uuid::Uuid,
    /// A narrowly typed UI intent.
    pub action: BarAction,
}

fn invalid() -> SandboxError {
    SandboxError::SharedMemory("invalid editor settings message".to_owned())
}

impl BarRequest {
    pub(crate) fn parse(text: &str) -> Result<Self, SandboxError> {
        if text.len() > 1024 {
            return Err(invalid());
        }
        let request: Self = serde_json::from_str(text).map_err(|_| invalid())?;
        match &request.action {
            BarAction::List { direction } if !(-1..=1).contains(direction) => Err(invalid()),
            BarAction::Save { name, .. }
                if name.trim().is_empty()
                    || name.chars().count() > 48
                    || name.contains(['/', '\\'])
                    || name.chars().any(char::is_control) =>
            {
                Err(invalid())
            }
            _ => Ok(request),
        }
    }
}

fn command(name: &str, value: &impl Serialize) -> Result<String, SandboxError> {
    let line = format!(
        "{name} {}\n",
        serde_json::to_string(value).map_err(|_| invalid())?
    );
    if line.len() > MAX_CONTROL_LINE_BYTES {
        return Err(invalid());
    }
    Ok(line)
}

impl SandboxGainChain {
    /// Opens the existing VST3 processor with a settings strip in its own window.
    pub fn open_editor_with_bar(
        &self,
        title: &str,
        bar: &EditorBar,
    ) -> Result<(i32, i32), SandboxError> {
        self.open_editor_command(&command("editor_open_bar", &(title, bar))?)
    }

    /// Polls a single intent without consuming gesture, capture or transport events.
    pub fn editor_bar_request(&self) -> Result<Option<BarRequest>, SandboxError> {
        let response =
            self.send_command_and_wait_timeout("editor_bar_poll\n", SANDBOX_EDITOR_TIMEOUT)?;
        match response.as_str() {
            "idle" => Ok(None),
            text => BarRequest::parse(text).map(Some),
        }
    }

    /// Sends only the state and visible choices for this processor.
    pub fn update_editor_bar(&self, bar: &EditorBar) -> Result<(), SandboxError> {
        let line = command("editor_bar_sync", bar)?;
        match self
            .send_command_and_wait_timeout(&line, SANDBOX_EDITOR_TIMEOUT)?
            .as_str()
        {
            "ok" => Ok(()),
            _ => Err(invalid()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn native_bar_cannot_choose_a_target_or_issue_an_arbitrary_command() {
        let ticket = uuid::Uuid::new_v4();
        let parse =
            |action| BarRequest::parse(&json!({"ticket":ticket,"action":action}).to_string());
        assert_eq!(
            parse(json!({"kind":"power"})).unwrap().action,
            BarAction::Power {}
        );
        assert!(parse(json!({"kind":"save","name":"音色 1","make_default":true})).is_ok());
        for bad in [
            json!({"kind":"load","preset_id":"unlisted","index":1}),
            json!({"kind":"power","instance":"other"}),
            json!({"kind":"list","direction":42}),
            json!({"kind":"save","name":"../wrong","make_default":false}),
            json!({"kind":"save","name":"a\nquit","make_default":false}),
            json!({"kind":"save","name":"あ".repeat(49),"make_default":false}),
            json!({"kind":"execute_batch"}),
        ] {
            assert!(parse(bad).is_err());
        }
        assert!(
            BarRequest::parse(
                &json!({"ticket":ticket,"action":{"kind":"power"},"path":"x"}).to_string()
            )
            .is_err()
        );
    }

    #[test]
    fn native_bar_wire_is_a_single_bounded_line() {
        let bar = EditorBar {
            selected: Some("name\r\nquit".into()),
            ..Default::default()
        };
        let line = command("editor_open_bar", &("x\neditor_close", &bar)).unwrap();
        assert_eq!(line.lines().count(), 1);
        assert!(command("editor_bar_sync", &"a".repeat(MAX_CONTROL_LINE_BYTES)).is_err());
    }
}
