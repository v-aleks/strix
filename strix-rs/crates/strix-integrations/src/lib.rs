//! Phase-8 integrations: web research and MCP connections.

pub mod mcp;
pub mod web;

pub use mcp::{McpConfig, McpManager};
pub use web::WebTools;

/// Register web and MCP tools on an existing registry.
pub fn register_integrations(registry: &mut strix_tools::ToolRegistry, mcp: &McpManager) {
    WebTools::new().register_into(registry);
    mcp.register_into(registry);
}
