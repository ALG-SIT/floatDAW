//! Typed, content-local input for the GUI-owned native plug-in controller.
use float_core::InstanceId;
use float_tools::{AgentToolDescription, ToolResult};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
/// Target for a native editor snapshot.
pub struct SnapshotArgs {
    /// Plug-in instance whose editor is open.
    pub instance_id: InstanceId,
}

#[derive(Deserialize, JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Input {
    Click {
        x: f64,
        y: f64,
    },
    Drag {
        x: f64,
        y: f64,
        to_x: f64,
        to_y: f64,
    },
    TypeText {
        text: String,
    },
    KeyPress {
        key: String,
    },
}
impl From<Input> for float_engine::PluginEditorInput {
    fn from(input: Input) -> Self {
        match input {
            Input::Click { x, y } => Self::Click { x, y },
            Input::Drag { x, y, to_x, to_y } => Self::Drag { x, y, to_x, to_y },
            Input::TypeText { text } => Self::TypeText { text },
            Input::KeyPress { key } => Self::KeyPress { key },
        }
    }
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
/// Input bound to an observed native editor and project revision.
pub struct InputArgs {
    /// Target plug-in instance.
    pub instance_id: InstanceId,
    /// Observation authorizing this input.
    pub snapshot_id: uuid::Uuid,
    /// Revision seen in the snapshot.
    pub expected_revision: u64,
    /// Content-local action.
    input: Input,
}

impl InputArgs {
    /// Consumes the validated action without exposing protocol variants.
    pub fn into_input(self) -> float_engine::PluginEditorInput {
        self.input.into()
    }
}

pub(crate) fn descriptions() -> Vec<AgentToolDescription> {
    vec![
        AgentToolDescription {method:"get_plugin_editor_snapshot".into(),
            description:"See the real native plug-in editor as an image to select a sound when an external plug-in is silent or unregistered. First open_plugin_editor and require kind=native. Inspect these pixels before each plugin_editor_input. The image covers only this plug-in's content, including GPU rendering; no separate desktop computer-use tool is needed. Requires the GUI on macOS 14.4+ or Windows 10 version 1903+/11 with Windows Graphics Capture; unsupported/headless/generic editors fail closed.".into(),
            parameters:serde_json::to_value(schemars::schema_for!(SnapshotArgs)).unwrap_or(json!({}))},
        AgentToolDescription {method:"plugin_editor_input".into(),
            description:"Operate the native plug-in shown by get_plugin_editor_snapshot to choose a fitting sound in the vendor browser instead of asking the user or falling back to a built-in. Supply its instance_id, snapshot_id and revision as expected_revision. Coordinates are normalized top-left content fractions [0,1). Actions: click, drag, type_text (up to 1024 bytes), key_press (enter/escape/tab/backspace/left/right/up/down only). Each observation is valid for one input for 120 seconds; capture and inspect again afterward. No system shortcuts or external window control. Native edits follow the existing CommandBus gesture fences. After confirming the sound plays, stop transport and save_plugin_preset (AU/VST3), then verify restoration and audio. If input_dispatched is true on failure, inspect a fresh image before retrying.".into(),
            parameters:serde_json::to_value(schemars::schema_for!(InputArgs)).unwrap_or(json!({}))},
    ]
}

pub(crate) type Controller = dyn Fn(&str, Value) -> ToolResult<Value> + Send + Sync;
