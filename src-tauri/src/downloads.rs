//! The download queue, as in cassett-ios: three at a time, pause, resume, retry, kept across
//! launches. It runs in the app process, so it carries on with the window closed; files then
//! serve playback through `api_proxy`, offline included.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_notification::NotificationExt;

const MAX_CONCURRENT: usize = 3;
const PROGRESS_STEP: f32 = 0.01;

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Status { Pending, Downloading, Paused, Failed, Completed }

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub id: String,
    pub title: String,
    pub artist: String,
    /// `/api/...` path the audio comes from.
    pub source: String,
    /// The catalog's own row, handed back to the player and the shelf untouched.
    pub track: serde_json::Value,
    pub status: Status,
    pub progress: f32,
    pub error: Option<String>,
    /// The file carries its own cover, served at `/api/local-art/<id>`.
    #[serde(default)]
    pub has_art: bool,
}

#[derive(Deserialize)]
pub struct NewItem { id: String, title: String, artist: String, source: String, track: serde_json::Value }

#[derive(Default)]
struct Inner {
    items: Vec<Item>,
    /// What to stop; a running task checks this between chunks.
    stop: HashMap<String, Arc<std::sync::atomic::AtomicBool>>,
    /// Finished since the queue was last idle, for the one "done" notification.
    batch_done: usize,
    batch_failed: usize,
}

#[derive(Default)]
pub struct Downloads { inner: Mutex<Inner> }

fn folder(app: &AppHandle) -> Result<PathBuf, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?.join("downloads");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// The extensions a finished song can have, by what is inside it.
const AUDIO_EXTS: [&str; 5] = ["mp3", "m4a", "flac", "wav", "ogg"];

fn ext_of(head: &[u8]) -> &'static str {
    match crate::api_proxy::audio_type(head) { "audio/mp4" => "m4a", "audio/flac" => "flac", "audio/wav" => "wav", "audio/ogg" => "ogg", _ => "mp3" }
}

fn head_of(path: &Path) -> [u8; 12] {
    let mut head = [0u8; 12];
    if let Ok(mut file) = std::fs::File::open(path) { let _ = std::io::Read::read(&mut file, &mut head); }
    head
}

/// The finished song for an id, under the extension of the format it is really in.
fn audio_path(dir: &Path, id: &str) -> PathBuf {
    let base = file_name(id);
    let base = base.trim_end_matches(".mp3");
    AUDIO_EXTS.iter().map(|ext| dir.join(format!("{base}.{ext}"))).find(|p| p.exists()).unwrap_or_else(|| dir.join(format!("{base}.mp3")))
}

/// Songs saved before the extension followed the format: an M4A kept as .mp3 gets its own name.
fn fix_extensions(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for path in entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "mp3")) {
        let ext = ext_of(&head_of(&path));
        if ext != "mp3" { let _ = std::fs::rename(&path, path.with_extension(ext)); }
    }
}

/// Ids come from the page, so they never get to name a path. Side files (.part, .art) keep this name.
fn file_name(id: &str) -> String {
    let safe: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{safe}.mp3")
}

fn save_and_tell(app: &AppHandle, inner: &Inner) {
    if let Ok(dir) = folder(app) {
        if let Ok(json) = serde_json::to_vec(&inner.items) {
            let temporary = dir.join("queue.json.tmp");
            if std::fs::write(&temporary, json).is_ok() {
                let _ = std::fs::rename(temporary, dir.join("queue.json"));
            }
        }
    }
    let _ = app.emit("downloads", &inner.items);
    show_activity(app, &inner.items);
}

/// The Dock shows the running queue: a count, and a bar for how far along it is.
fn show_activity(app: &AppHandle, items: &[Item]) {
    let open: Vec<&Item> = items.iter().filter(|i| matches!(i.status, Status::Pending | Status::Downloading)).collect();
    let Some(window) = app.get_webview_window("main") else { return };
    let _ = window.set_badge_count((!open.is_empty()).then_some(open.len() as i64));
    let progress = (open.iter().map(|i| i.progress).sum::<f32>() / open.len().max(1) as f32 * 100.0) as u64;
    let _ = window.set_progress_bar(tauri::window::ProgressBarState {
        status: Some(if open.is_empty() { tauri::window::ProgressBarStatus::None } else { tauri::window::ProgressBarStatus::Normal }),
        progress: Some(progress),
    });
}

pub fn start(app: &AppHandle) {
    let state = app.state::<Downloads>();
    let mut inner = state.inner.lock().expect("downloads");
    if let Ok(dir) = folder(app) {
        fix_extensions(&dir);
        if let Ok(bytes) = std::fs::read(dir.join("queue.json")) {
            inner.items = serde_json::from_slice(&bytes).unwrap_or_default();
        }
    }
    for item in &mut inner.items {
        if item.status == Status::Downloading { item.status = Status::Pending; }
    }
    drop(inner);
    pump(app);
}

/// Starts whatever fits in the free slots.
fn pump(app: &AppHandle) {
    let state = app.state::<Downloads>();
    let mut inner = state.inner.lock().expect("downloads");
    let running = inner.items.iter().filter(|i| i.status == Status::Downloading).count();
    let next: Vec<usize> = inner.items.iter().enumerate().filter(|(_, i)| i.status == Status::Pending).map(|(n, _)| n).take(MAX_CONCURRENT.saturating_sub(running)).collect();
    for n in next {
        inner.items[n].status = Status::Downloading;
        inner.items[n].error = None;
        let item = inner.items[n].clone();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        inner.stop.insert(item.id.clone(), stop.clone());
        let task_app = app.clone();
        tauri::async_runtime::spawn(async move {
            let outcome = run(&task_app, &item, &stop).await;
            finish(&task_app, &item.id, outcome);
        });
    }
    save_and_tell(app, &inner);
    let idle = inner.items.iter().all(|i| !matches!(i.status, Status::Pending | Status::Downloading));
    if idle && inner.batch_done + inner.batch_failed > 0 {
        let (done, failed) = (inner.batch_done, inner.batch_failed);
        inner.batch_done = 0;
        inner.batch_failed = 0;
        drop(inner);
        let body = if failed > 0 { format!("{done} ✓   {failed} ✗") } else { format!("{done} ✓") };
        let _ = app.notification().builder().title("Cassett").body(body).show();
    }
}

enum Outcome { Done, Stopped, Failed(String) }

async fn run(app: &AppHandle, item: &Item, stop: &std::sync::atomic::AtomicBool) -> Outcome {
    let result: Result<Outcome, String> = async {
        let dir = folder(app)?;
        let partial = dir.join(format!("{}.part", file_name(&item.id)));
        // Picks up where a pause or a lost connection left off.
        let have = std::fs::metadata(&partial).map_or(0, |m| m.len());
        let mut response = crate::api_proxy::start_range_download(&item.source, have).await?;
        let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
        let mut file = std::fs::OpenOptions::new().create(true).write(true).append(resumed).truncate(!resumed).open(&partial).map_err(|e| e.to_string())?;
        let mut written = if resumed { have } else { 0 };
        let total = response.content_length().unwrap_or(0) + written;
        let mut shown = 0.0;
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            if stop.load(std::sync::atomic::Ordering::Relaxed) { return Ok(Outcome::Stopped); }
            file.write_all(&chunk).map_err(|e| e.to_string())?;
            written += chunk.len() as u64;
            let progress = if total > 0 { written as f32 / total as f32 } else { 0.0 };
            if progress - shown > PROGRESS_STEP {
                shown = progress;
                let state = app.state::<Downloads>();
                let mut inner = state.inner.lock().map_err(|e| e.to_string())?;
                if let Some(row) = inner.items.iter_mut().find(|i| i.id == item.id) { row.progress = progress; }
                let _ = app.emit("downloads", &inner.items);
                show_activity(app, &inner.items);
            }
        }
        drop(file);
        if written == 0 { return Err("empty file".into()); }
        let base = file_name(&item.id);
        let finished = dir.join(format!("{}.{}", base.trim_end_matches(".mp3"), ext_of(&head_of(&partial))));
        std::fs::rename(&partial, &finished).map_err(|e| e.to_string())?;
        // The picture inside the file, for when the catalog's cover cannot be reached.
        let art = std::fs::read(&finished).ok().and_then(crate::audio::decode::embedded_art);
        if let Some((kind, data)) = art {
            let _ = std::fs::write(dir.join(format!("{}.art", file_name(&item.id))), data);
            let _ = std::fs::write(dir.join(format!("{}.art-type", file_name(&item.id))), kind);
            let state = app.state::<Downloads>();
            let marked = state.inner.lock().map(|mut inner| {
                if let Some(row) = inner.items.iter_mut().find(|i| i.id == item.id) { row.has_art = true; }
            });
            drop(marked);
        }
        Ok(Outcome::Done)
    }.await;
    result.unwrap_or_else(Outcome::Failed)
}

fn finish(app: &AppHandle, id: &str, outcome: Outcome) {
    let state = app.state::<Downloads>();
    {
        let mut inner = state.inner.lock().expect("downloads");
        inner.stop.remove(id);
        let mut counted = (0, 0);
        if let Some(row) = inner.items.iter_mut().find(|i| i.id == id) {
            match outcome {
                Outcome::Done => { row.status = Status::Completed; row.progress = 1.0; counted.0 = 1; }
                // Paused or removed: whoever stopped it has set the row already.
                Outcome::Stopped => {}
                Outcome::Failed(error) => { row.status = Status::Failed; row.error = Some(error); counted.1 = 1; }
            }
        }
        inner.batch_done += counted.0;
        inner.batch_failed += counted.1;
    }
    pump(app);
}

/// A downloaded song's own cover: (media type, bytes).
pub fn local_art(app: &AppHandle, id: &str) -> Option<(String, Vec<u8>)> {
    let dir = folder(app).ok()?;
    let name = file_name(id);
    let data = std::fs::read(dir.join(format!("{name}.art"))).ok()?;
    let kind = std::fs::read_to_string(dir.join(format!("{name}.art-type"))).unwrap_or_else(|_| "image/jpeg".into());
    Some((kind, data))
}

/// The finished file behind an API path, for playback and the decks.
pub fn local_file(app: &AppHandle, api_path: &str) -> Option<PathBuf> {
    let state = app.state::<Downloads>();
    let inner = state.inner.lock().ok()?;
    let path = api_path.split('?').next()?;
    let item = inner.items.iter().find(|i| i.status == Status::Completed && (i.source.split('?').next() == Some(path) || path == format!("/api/mp3/{}", i.id)))?;
    let file = audio_path(&folder(app).ok()?, &item.id);
    file.exists().then_some(file)
}

fn change(app: &AppHandle, state: &Downloads, edit: impl FnOnce(&mut Inner)) -> Result<(), String> {
    edit(&mut *state.inner.lock().map_err(|e| e.to_string())?);
    pump(app);
    Ok(())
}

fn halt(inner: &Inner, id: &str) {
    if let Some(stop) = inner.stop.get(id) { stop.store(true, std::sync::atomic::Ordering::Relaxed); }
}

#[tauri::command]
pub fn downloads_list(state: State<Downloads>) -> Result<Vec<Item>, String> {
    Ok(state.inner.lock().map_err(|e| e.to_string())?.items.clone())
}

#[tauri::command]
pub fn downloads_add(app: AppHandle, state: State<Downloads>, items: Vec<NewItem>) -> Result<(), String> {
    change(&app, &state, |inner| {
        for new in items {
            if !new.source.starts_with("/api/") { continue; }
            match inner.items.iter_mut().find(|i| i.id == new.id) {
                Some(row) if row.status == Status::Completed || row.status == Status::Downloading || row.status == Status::Pending => {}
                Some(row) => row.status = Status::Pending,
                None => inner.items.push(Item { id: new.id, title: new.title, artist: new.artist, source: new.source, track: new.track, status: Status::Pending, progress: 0.0, error: None, has_art: false }),
            }
        }
    })
}

#[tauri::command]
pub fn downloads_pause(app: AppHandle, state: State<Downloads>, ids: Option<Vec<String>>) -> Result<(), String> {
    change(&app, &state, |inner| {
        let chosen: Vec<String> = inner.items.iter().filter(|i| matches!(i.status, Status::Pending | Status::Downloading) && ids.as_ref().is_none_or(|ids| ids.contains(&i.id))).map(|i| i.id.clone()).collect();
        for id in chosen {
            halt(inner, &id);
            if let Some(row) = inner.items.iter_mut().find(|i| i.id == id) { row.status = Status::Paused; }
        }
    })
}

#[tauri::command]
pub fn downloads_resume(app: AppHandle, state: State<Downloads>, ids: Option<Vec<String>>) -> Result<(), String> {
    change(&app, &state, |inner| {
        for row in &mut inner.items {
            if matches!(row.status, Status::Paused | Status::Failed) && ids.as_ref().is_none_or(|ids| ids.contains(&row.id)) {
                row.status = Status::Pending;
            }
        }
    })
}

/// Takes rows off the queue and their files off the disk. `None` clears only what has failed or
/// is still to come: finished songs stay until someone removes them by name.
#[tauri::command]
pub fn downloads_remove(app: AppHandle, state: State<Downloads>, ids: Option<Vec<String>>) -> Result<(), String> {
    let dir = folder(&app)?;
    change(&app, &state, |inner| {
        let chosen: Vec<String> = inner.items.iter().filter(|i| ids.as_ref().map_or(i.status != Status::Completed, |ids| ids.contains(&i.id))).map(|i| i.id.clone()).collect();
        for id in &chosen {
            halt(inner, id);
            let name = file_name(id);
            let _ = std::fs::remove_file(audio_path(&dir, id));
            let _ = std::fs::remove_file(dir.join(format!("{name}.part")));
            let _ = std::fs::remove_file(dir.join(format!("{name}.art")));
            let _ = std::fs::remove_file(dir.join(format!("{name}.art-type")));
        }
        inner.items.retain(|i| !chosen.contains(&i.id));
    })
}

/// Every download, finished or not, and its files: Settings → Storage → Clear.
pub fn remove_everything(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<Downloads>();
    let dir = folder(app)?;
    change(app, &state, |inner| {
        for id in inner.items.iter().map(|i| i.id.clone()).collect::<Vec<_>>() { halt(inner, &id); }
        inner.items.clear();
    })?;
    for entry in std::fs::read_dir(&dir).map_err(|e| e.to_string())?.flatten() {
        if entry.file_name() != "queue.json" { let _ = std::fs::remove_file(entry.path()); }
    }
    Ok(())
}

/// A copy in the system's Downloads folder, under the song's name.
#[tauri::command]
pub async fn downloads_export(app: AppHandle, state: State<'_, Downloads>, id: String) -> Result<String, String> {
    let inner = state.inner.lock().map_err(|e| e.to_string())?;
    let item = inner.items.iter().find(|i| i.id == id && i.status == Status::Completed).ok_or("not downloaded")?;
    let source = audio_path(&folder(&app)?, &id);
    let ext = ext_of(&head_of(&source));
    let name: String = format!("{} - {}.{ext}", item.title, item.artist).chars().map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c }).collect();
    let target = app.path().download_dir().map_err(|e| e.to_string())?.join(name);
    std::fs::copy(&source, &target).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

/// A server notification from the inbox, as a system one.
#[tauri::command]
pub fn notify(app: AppHandle, title: String, body: String) -> Result<(), String> {
    app.notification().builder().title(title).body(body).show().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::file_name;

    #[test]
    fn ids_cannot_name_a_path() {
        assert_eq!(file_name("../../etc/passwd"), "______etc_passwd.mp3");
        assert_eq!(file_name("AbC-1_2"), "AbC-1_2.mp3");
        assert_eq!(super::ext_of(b"\0\0\0\x20ftypM4A "), "m4a");
        assert_eq!(super::ext_of(b"ID3\x04\0\0\0\0\0\0\0\0"), "mp3");
    }
}
