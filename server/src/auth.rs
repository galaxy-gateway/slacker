//! Shared-secret auth for the localhost listeners (#93). Single-user, single-machine model: not
//! TLS, not multi-user — just enough to close the local-injection hole where any process could
//! connect to the WS port (`127.0.0.1:8765`) and inject fabricated Slack frames, or hit the control
//! socket. The daemon mints a 32-byte token on first run (`~/.local/share/slacker/token`, 0600);
//! the extension pastes it once and the MCP server reads the file directly (same user, zero config).
//! `SLACKER_TOKEN` overrides the file for both sides.

use std::io::Read;
use std::path::PathBuf;

use anyhow::{anyhow, Context, Result};

/// Token file path: beside the DB. Overridable indirectly via `SLACKER_DB`'s directory.
pub fn token_path() -> PathBuf {
    crate::db_path()
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("token")
}

/// 64 hex chars from 32 OS-random bytes. Reads `/dev/urandom` to avoid a crypto-RNG dependency —
/// the daemon and control socket are Unix-only (the WS binds loopback; the control path is a Unix
/// socket), so this is portable across the supported targets (macOS/Linux).
fn generate_token() -> Result<String> {
    let mut buf = [0u8; 32];
    let mut f = std::fs::File::open("/dev/urandom").context("open /dev/urandom")?;
    f.read_exact(&mut buf).context("read /dev/urandom")?;
    Ok(buf.iter().map(|b| format!("{b:02x}")).collect())
}

/// Daemon side: resolve the token, generating + persisting it (0600) on first run. `SLACKER_TOKEN`
/// wins and is used in-memory without touching the file. A pre-existing token file that is group/
/// world readable is tightened and a loud warning is logged.
pub fn load_or_create_token() -> Result<String> {
    if let Ok(t) = std::env::var("SLACKER_TOKEN") {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return Ok(t);
        }
    }
    let path = token_path();
    if let Ok(s) = std::fs::read_to_string(&path) {
        let t = s.trim().to_string();
        if !t.is_empty() {
            enforce_owner_only(&path);
            return Ok(t);
        }
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let token = generate_token()?;
    std::fs::write(&path, &token).with_context(|| format!("write token {}", path.display()))?;
    set_mode_600(&path);
    tracing::info!(path = %path.display(), "generated auth token (0600)");
    Ok(token)
}

/// Client side (MCP / smoke): read the token from `SLACKER_TOKEN` or the token file. Errors when
/// neither is present so a misconfigured client fails loudly instead of sending an empty token.
pub fn read_token() -> Result<String> {
    if let Ok(t) = std::env::var("SLACKER_TOKEN") {
        let t = t.trim().to_string();
        if !t.is_empty() {
            return Ok(t);
        }
    }
    let path = token_path();
    let s = std::fs::read_to_string(&path).map_err(|e| {
        anyhow!(
            "no auth token: set SLACKER_TOKEN or start the daemon to mint {} ({e})",
            path.display()
        )
    })?;
    let t = s.trim().to_string();
    if t.is_empty() {
        return Err(anyhow!("auth token file is empty: {}", path.display()));
    }
    Ok(t)
}

/// Constant-time token comparison — avoids leaking the matched prefix length via timing. Cheap; the
/// token is short, but there is no reason to use a short-circuiting compare on a secret.
pub fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Set a file to 0600 (owner read/write only). No-op error handling — callers warn separately.
#[cfg(unix)]
pub fn set_mode_600(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(e) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)) {
        tracing::warn!(path = %path.display(), error = %e, "could not chmod 0600");
    }
}

#[cfg(not(unix))]
pub fn set_mode_600(_path: &std::path::Path) {}

/// Warn loudly if `path` is group/world accessible, then tighten it to 0600. Used at startup for the
/// token, DB, and control socket so a pre-existing loose file does not silently stay readable.
#[cfg(unix)]
pub fn enforce_owner_only(path: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mode = meta.permissions().mode();
        if mode & 0o077 != 0 {
            tracing::warn!(
                path = %path.display(),
                mode = format!("{:o}", mode & 0o777),
                "file was group/world accessible — tightening to 0600"
            );
        }
    }
    set_mode_600(path);
}

#[cfg(not(unix))]
pub fn enforce_owner_only(_path: &std::path::Path) {}
