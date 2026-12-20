//! Settings → Storage: what the app keeps on this computer, by kind, and clearing each kind.

use serde::Serialize;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager, State};

#[derive(Serialize)]
pub struct Usage { kind: &'static str, bytes: u64, items: u64 }

fn size(path: &Path) -> (u64, u64) {
    let Ok(meta) = std::fs::symlink_metadata(path) else { return (0, 0) };
    if meta.is_file() { return (meta.len(), 1); }
    let mut total = (0, 0);
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        let (bytes, items) = size(&entry.path());
        total = (total.0 + bytes, total.1 + items);
    }
    total
}

fn data(app: &AppHandle, name: &str) -> Option<PathBuf> { app.path().app_data_dir().ok().map(|d| d.join(name)) }
fn cache(app: &AppHandle, name: &str) -> Option<PathBuf> { app.path().app_cache_dir().ok().map(|d| d.join(name)) }

/// Stems: one folder per separated song, with the app's data (and, from versions before, in the
/// cache), plus the cached copy of each song they were made from.
fn stem_entries(app: &AppHandle) -> Vec<PathBuf> {
    [data(app, "stems"), cache(app, "stems")].into_iter().flatten()
        .flat_map(|dir| std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect::<Vec<_>>())
        .collect()
}

#[tauri::command]
pub async fn storage_usage(app: AppHandle, library: State<'_, crate::library::Library>) -> Result<Vec<Usage>, String> {
    let downloads = data(&app, "downloads").map(|d| size(&d)).unwrap_or_default();
    let stems = stem_entries(&app).iter().fold((0, 0), |acc, path| {
        let (bytes, _) = size(path);
        (acc.0 + bytes, acc.1 + u64::from(path.extension().is_some_and(|e| e == "htdemucs")))
    });
    let analysis: (u64, u64) = library.0.lock().map_err(|e| e.to_string())?
        .query_row("SELECT COALESCE(SUM(LENGTH(data)), 0), COUNT(*) FROM analysis", [], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)))
        .map_err(|e| e.to_string())?;
    let models = data(&app, "models").map(|d| size(&d)).unwrap_or_default();
    let images = crate::image_cache::dir(&app).map(|d| size(&d)).unwrap_or_default();
    // Song files each have a `.mp3` and its queue entry; count songs, not files.
    let songs = std::fs::read_dir(data(&app, "downloads").unwrap_or_default()).into_iter().flatten().flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "mp3")).count() as u64;
    Ok(vec![
        Usage { kind: "downloads", bytes: downloads.0, items: songs },
        Usage { kind: "stems", bytes: stems.0, items: stems.1 },
        Usage { kind: "analysis", bytes: analysis.0, items: analysis.1 },
        Usage { kind: "models", bytes: models.0, items: models.1 },
        Usage { kind: "images", bytes: images.0, items: images.1 },
    ])
}

/// Clears one kind. Downloads and stems come back only by doing them again; models download on use.
#[tauri::command]
pub async fn storage_clear(app: AppHandle, kind: String) -> Result<(), String> {
    match kind.as_str() {
        "downloads" => crate::downloads::remove_everything(&app),
        "stems" => {
            for path in stem_entries(&app) {
                let _ = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
            }
            crate::library::forget_all_stems(&app);
            Ok(())
        }
        "analysis" => { crate::library::forget_all_analysis(&app); Ok(()) }
        "models" => {
            if let Some(dir) = data(&app, "models") { let _ = std::fs::remove_dir_all(dir); }
            Ok(())
        }
        "images" => { crate::image_cache::clear(&app); Ok(()) }
        _ => Err("unknown kind".into()),
    }
}

/// The header's meter: the whole computer's processor and memory use, and what this app keeps on
/// disk (measured at most every 30 seconds).
#[derive(Serialize)]
pub struct Stats { cpu: f32, memory: u64, memory_total: u64, disk: u64 }

struct Meter { system: sysinfo::System, disk: u64, disk_at: Option<std::time::Instant> }
static METER: std::sync::Mutex<Option<Meter>> = std::sync::Mutex::new(None);

#[tauri::command]
pub async fn app_stats(app: AppHandle) -> Result<Stats, String> {
    let refresh_disk = {
        let guard = METER.lock().map_err(|e| e.to_string())?;
        guard.as_ref().and_then(|m| m.disk_at).is_none_or(|at| at.elapsed().as_secs() >= 30)
    };
    let disk = if refresh_disk {
        let dirs = [app.path().app_data_dir().ok(), app.path().app_cache_dir().ok(), app.path().app_local_data_dir().ok()];
        let mut seen = std::collections::HashSet::new();
        Some(tauri::async_runtime::spawn_blocking(move || dirs.into_iter().flatten().filter(|d| seen.insert(d.clone())).map(|d| size(&d).0).sum::<u64>())
            .await.map_err(|e| e.to_string())?)
    } else { None };
    let mut guard = METER.lock().map_err(|e| e.to_string())?;
    let meter = guard.get_or_insert_with(|| Meter { system: sysinfo::System::new(), disk: 0, disk_at: None });
    if let Some(disk) = disk { meter.disk = disk; meter.disk_at = Some(std::time::Instant::now()); }
    meter.system.refresh_cpu_usage();
    meter.system.refresh_memory();
    Ok(Stats { cpu: meter.system.global_cpu_usage(), memory: meter.system.used_memory(), memory_total: meter.system.total_memory(), disk: meter.disk })
}
