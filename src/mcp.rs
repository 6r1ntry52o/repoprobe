//! The MCP server (`repoprobe mcp`) and its registration for the agents.

use crate::install::{Item, Options};
use std::path::Path;

/// Registers the MCP server for Claude Code, Copilot CLI and VS Code (user level).
pub fn register(_bin: &Path, _options: &Options) -> Vec<Item> {
    Vec::new()
}
