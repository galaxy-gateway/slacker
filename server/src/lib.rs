//! Slacker shared library: DB access, data models, WS protocol, and the alert engine.
//! Used by both the `slacker-daemon` (writer) and `slacker-mcp` (reader) binaries.

pub mod alerts;
pub mod db;
pub mod models;
pub mod protocol;

use std::path::PathBuf;

/// Default SQLite path: ~/.local/share/slacker/slacker.db (overridable via SLACKER_DB).
pub fn db_path() -> PathBuf {
    if let Ok(p) = std::env::var("SLACKER_DB") {
        return PathBuf::from(p);
    }
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("slacker").join("slacker.db")
}
