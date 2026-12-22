//! Shared session, automation and headless runtime.

mod acp;
pub mod agent_adapter;
mod agent_music_operations;
pub mod agent_plugin_computer;
pub mod agent_plugin_presets;
mod agent_runtime_operations;
mod agent_sound_recording;
mod agent_trace;
mod agent_track_presets;
mod agent_visual;
pub mod ai_planning;
/// AI provider clients and types.
pub mod ai_provider;
/// Reasoning levels per provider and model.
pub mod ai_reasoning;
mod ai_reply_style;
pub mod ai_tools;
/// Automation RPC server (headless mode, or the GUI shell with `--automation`).
pub mod automation;
/// Shell-independent runtime construction and startup policies.
pub mod boot;
/// ChatGPT plan Responses contracts.
pub mod chatgpt_auth;
pub mod chatgpt_plan;
pub mod command_core;
pub mod conversation_log;
pub mod engine_policy;
/// Backend event delivery abstraction.
pub mod events;
/// Project editing and transport views.
pub mod facade;
pub mod factory_instruments;
pub mod factory_kit;
/// Headless (no window, no Tauri) entry point.
pub mod headless;
/// Running-process registration that protects other processes from an app update.
pub mod instances;
/// Launch argument parsing.
pub mod launch;
pub mod loop_search;
/// Waveform reads for the loop browser.
pub mod loop_waveform;
pub mod model_download;
pub mod partner;
/// Projectless plug-in catalog and discovery lifecycle.
pub mod plugin_catalog;
mod plugin_presets;
mod plugin_sound_library;
pub mod retired_data;
mod runtime;
mod sample_musical;
pub use sample_musical::SampleFilters;
/// Secure storage for credentials and API keys.
pub mod secrets;
pub mod session;
/// Application settings management.
pub mod settings;
mod sound_capture;
mod sound_embedding;
mod transport_toggle;

pub use facade::{
    BackendStatusView, DesktopError, DesktopFacade, DesktopStateView, HistoryMoveView,
    ImportFileInfo, ImportFileKind, ImportTempoApplied, ImportTempoSource, MusicalPositionView,
    PluginBusEndpointView, PluginBusLayoutView, TransportAction, TransportView,
};
#[cfg(test)]
use session::discover_native_startup;
pub use session::{DesktopRuntime, StartupPhase, StartupState};

pub use runtime::{AudioMode, ResidentHttpServer};
