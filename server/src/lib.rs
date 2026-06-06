//! Slacker shared library: DB access, data models, WS protocol, and the alert engine.
//! Used by both the `slacker-daemon` (writer) and `slacker-mcp` (reader) binaries.

pub mod alerts;
pub mod control;
pub mod db;
pub mod models;
pub mod protocol;
pub mod safety;

use std::path::PathBuf;

/// Default SQLite path: ~/.local/share/slacker/slacker.db (overridable via SLACKER_DB).
///
/// Uses XDG `~/.local/share` on every platform on purpose. `dirs::data_dir()` resolves
/// to `~/Library/Application Support` on macOS, which would split the daemon (writer) and
/// MCP (reader) onto two different DB files — the Makefile pins `SLACKER_DB` to the XDG
/// path, so the default must match it cross-platform.
pub fn db_path() -> PathBuf {
    if let Ok(p) = std::env::var("SLACKER_DB") {
        return PathBuf::from(p);
    }
    let base = dirs::home_dir()
        .map(|h| h.join(".local").join("share"))
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("slacker").join("slacker.db")
}
