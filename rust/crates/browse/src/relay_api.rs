//! The pieces of browse-relay this binary uses outside the relay process, resolved for this environment.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

pub use browse_relay::paths::Paths;
pub use browse_relay::protocol::DEFAULT_PORT;

pub fn paths() -> Paths {
    Paths::from_env()
}

/// Where `install` puts the executable: $OPENCODE_BROWSER_HOME/bin, else $XDG_BIN_HOME, else ~/.local/bin.
pub fn bin_root() -> PathBuf {
    if let Some(home) = std::env::var_os("OPENCODE_BROWSER_HOME").filter(|h| !h.is_empty()) {
        return PathBuf::from(home).join("bin");
    }
    std::env::var_os("XDG_BIN_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| crate::setup::home().join(".local").join("bin"))
}

/// The port the running relay listens on (a pinned port, else a live relay.json's, else 19988).
pub fn port() -> u16 {
    browse_relay::port::resolve_port(&paths())
}

pub fn endpoint() -> String {
    format!("http://127.0.0.1:{}", port())
}

/// This install's relay token, created on first use. Cached by (path, mtime, len): a rewritten
/// token file (rotation/revocation) changes mtime and reloads; a deleted one fails the stat and
/// goes through the creating path, exactly as an uncached read would.
static TOKEN_CACHE: Mutex<Option<(PathBuf, SystemTime, u64, String)>> = Mutex::new(None);

pub fn token() -> Option<String> {
    let file = paths().relay_token();
    if let Ok(meta) = std::fs::metadata(&file) {
        if let Ok(modified) = meta.modified() {
            let cache = TOKEN_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some((cached_file, cached_modified, cached_len, cached_token)) = cache.as_ref() {
                if cached_file == &file && *cached_modified == modified && *cached_len == meta.len() {
                    return Some(cached_token.clone());
                }
            }
        }
    }
    browse_core::perf::inc_proxy_token_load();
    let token = browse_relay::secrets::relay_token(&paths()).ok()?;
    if let Ok(meta) = std::fs::metadata(&file) {
        if let Ok(modified) = meta.modified() {
            let mut cache = TOKEN_CACHE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            *cache = Some((file, modified, meta.len(), token.clone()));
        }
    }
    Some(token)
}

pub fn browse_files() -> [PathBuf; 4] {
    let paths = paths();
    [paths.config, paths.data, paths.state, paths.cache]
}
