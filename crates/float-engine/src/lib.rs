//! v3 §2/§5 Phase 0 real-time playback, backend isolation, and Engine Service.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod backend;
mod bus_stage;
mod capture;
mod event;
mod graph;
mod injection;
mod master_output;
mod metering;
/// Bounded scheduling shared by offline engine and analysis clients.
#[doc(hidden)]
pub mod offline_batch;
mod recording;
mod render_audit;
mod runtime;
pub mod semantic_graph_ir;
mod service;
mod state_lease;
mod timing;
mod transport;
mod transport_map;
mod worker_pool;

pub use backend::*;
pub use capture::*;
pub use event::*;
pub use float_plugin_sandbox::PluginHealth;
pub use graph::*;
pub use injection::*;
pub use master_output::*;
pub use metering::*;
pub use recording::*;
pub use render_audit::*;
pub use runtime::*;
pub use service::*;
pub use timing::*;
pub use transport::*;
pub use worker_pool::*;

mod plugin_capture;
mod plugin_editor;
mod sound_probe;
pub use plugin_editor::{
    BarAction, BarPreset, BarRequest, EditorBar, NativePluginEditor, PluginEditorInput,
    SandboxEditorEvent, SandboxEditorEventBatch, SandboxEditorEventKind,
};
pub use sound_probe::*;
