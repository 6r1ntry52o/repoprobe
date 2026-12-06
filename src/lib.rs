pub mod clangd_database;
pub mod include_scan;
pub mod index;
pub mod jobs;
pub mod lsp;
pub mod mirror;
pub mod model;
pub mod prepare;
mod process;
pub mod status;
pub mod storage;
pub mod workspace;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
