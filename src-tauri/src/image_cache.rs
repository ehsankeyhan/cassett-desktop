//! Covers on disk. Pictures reach the page through `cassett-api://`, and a web view keeps nothing
//! it got from a custom scheme, so without this every launch downloaded every cover again (the
//! server also allows only five minutes of caching). Kept in the app's cache folder for a week;
//! Settings → Storage clears it.

use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::Duration;
use tauri::{AppHandle, Manager};

const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);

pub fn dir(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_cache_dir().ok().map(|d| d.join("images"))
}

/// Only plain covers: `/api/image/<key>`. `newest`, `mosaic/…` and the like can change in place.
pub fn cacheable(method: &str, path_and_query: &str) -> bool {
    method == "GET"
        && path_and_query.strip_prefix("/api/image/").is_some_and(|rest| {
            !rest.is_empty() && !rest.contains(['/', '?']) && !matches!(rest, "newest" | "generate" | "old")
        })
}

fn file(app: &AppHandle, path: &str) -> Option<PathBuf> {
    let hash = Sha256::digest(path.as_bytes());
    let name: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    dir(app).map(|d| d.join(name))
}

/// (content type, bytes), if held and not older than a week.
pub fn read(app: &AppHandle, path: &str) -> Option<(String, Vec<u8>)> {
    let file = file(app, path)?;
    let age = std::fs::metadata(&file).ok()?.modified().ok()?.elapsed().unwrap_or_default();
    if age > KEEP {
        let _ = std::fs::remove_file(&file);
        return None;
    }
    let stored = std::fs::read(&file).ok()?;
    // First line is the content type, then the picture.
    let split = stored.iter().position(|&b| b == b'\n')?;
    let kind = String::from_utf8(stored[..split].to_vec()).ok()?;
    Some((kind, stored[split + 1..].to_vec()))
}

pub fn write(app: &AppHandle, path: &str, kind: &str, body: &[u8]) {
    let (Some(dir), Some(file)) = (dir(app), file(app, path)) else { return };
    if !kind.starts_with("image/") || body.is_empty() { return; }
    let _ = std::fs::create_dir_all(&dir);
    let mut stored = Vec::with_capacity(kind.len() + 1 + body.len());
    stored.extend_from_slice(kind.as_bytes());
    stored.push(b'\n');
    stored.extend_from_slice(body);
    let partial = file.with_extension("part");
    if std::fs::write(&partial, stored).is_ok() {
        let _ = std::fs::rename(&partial, &file);
    }
}

pub fn clear(app: &AppHandle) {
    if let Some(dir) = dir(app) { let _ = std::fs::remove_dir_all(dir); }
}
