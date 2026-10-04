//! v3 §6 and §11 Tool API plus the Phase 0 MCP stdio adapter.

#![deny(missing_docs)]
#![forbid(unsafe_code)]

mod api;
mod bridge;
mod demos;
mod http;
mod launcher;
mod mcp;
mod metrics;
mod project;
mod schema;
mod templates;

pub use api::*;
pub use bridge::*;
pub use http::*;
pub use launcher::*;
pub use mcp::*;
pub use metrics::*;
pub use project::*;
pub use schema::*;
pub use templates::*;
