//! v3 §6 and §11 Tool API plus the Phase 0 MCP stdio adapter.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod agent_api;
mod agent_confirmation;
mod analysis_jobs;
mod api;
mod bridge;
mod demos;
mod http;
mod launcher;
mod mcp;
mod metrics;
mod production;
mod project;
mod schema;
mod shared_agent_adapter;
mod skills;
mod templates;

pub use agent_api::*;
pub use analysis_jobs::*;
pub use api::*;
pub use bridge::*;
pub use http::*;
pub use launcher::*;
pub use mcp::*;
pub use metrics::*;
pub use production::*;
pub use project::*;
pub use schema::*;
pub use shared_agent_adapter::*;
pub use skills::*;
pub use templates::*;
