//! The DJ's own library on this computer: folders the listener adds, the songs in them, and what
//! is known about each song (stems, analysis). One SQLite file in the app's data folder.

use crate::audio::decode;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};

const AUDIO: [&str; 9] = ["mp3", "wav", "flac", "aiff", "aif", "m4a", "aac", "ogg", "opus"];

pub struct Library(pub Mutex<Connection>);

impl Library {
    pub fn open(app: &AppHandle) -> Result<Self, String> {
        let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let db = Connection::open(dir.join("library.sqlite")).map_err(|e| e.to_string())?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS folders (
               id INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, name TEXT NOT NULL, added_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS local_tracks (
               id TEXT PRIMARY KEY, folder_id INTEGER NOT NULL REFERENCES folders(id) ON DELETE CASCADE,
               path TEXT NOT NULL UNIQUE, title TEXT NOT NULL, artist TEXT NOT NULL, album TEXT NOT NULL,
               duration_ms INTEGER, size INTEGER NOT NULL, modified INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS local_tracks_folder ON local_tracks(folder_id);
             CREATE TABLE IF NOT EXISTS stems (
               track_id TEXT PRIMARY KEY, dir TEXT NOT NULL, made_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS analysis (
               track_id TEXT PRIMARY KEY, data TEXT NOT NULL, version INTEGER NOT NULL, made_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS playlists (
               id INTEGER PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL);
             CREATE TABLE IF NOT EXISTS playlist_tracks (
               playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE, track_id TEXT NOT NULL,
               position INTEGER NOT NULL, data TEXT NOT NULL, PRIMARY KEY (playlist_id, track_id));
             PRAGMA foreign_keys = ON;",
        ).map_err(|e| e.to_string())?;
        // Rows read before tags came from lofty are read again once.
        let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
        if version < 2 {
            let rows: Vec<(String, String)> = {
                let mut q = db.prepare("SELECT id, path FROM local_tracks").map_err(|e| e.to_string())?;
                let found = q.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).map_err(|e| e.to_string())?.flatten().collect();
                found
            };
            for (id, path) in rows {
                let (title, artist, album, length) = read_tags(Path::new(&path));
                let _ = db.execute("UPDATE local_tracks SET title = ?2, artist = ?3, album = ?4, duration_ms = COALESCE(?5, duration_ms) WHERE id = ?1",
                    params![id, title, artist, album, length]);
            }
            db.execute_batch("PRAGMA user_version = 2").map_err(|e| e.to_string())?;
        }
        Ok(Self(Mutex::new(db)))
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// A song's id in the library: `local:` and a hash of its path, stable across rescans.
fn local_id(path: &Path) -> String {
    let digest = Sha256::digest(path.to_string_lossy().as_bytes());
    format!("local:{}", digest.iter().take(10).map(|b| format!("{b:02x}")).collect::<String>())
}

#[derive(Serialize)]
pub struct Folder { id: i64, path: String, name: String, tracks: i64, missing: bool }

#[derive(Serialize)]
pub struct LocalTrack { id: String, path: String, title: String, artist: String, album: String, duration_ms: Option<i64>, folder_id: i64 }

/// Title, artist, album and length from the file's own tags (ID3, MP4, Vorbis, APE…); the file
/// name when it has no title.
fn read_tags(path: &Path) -> (String, String, String, Option<i64>) {
    use lofty::{file::{AudioFile, TaggedFileExt}, tag::Accessor};
    let fallback = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let Ok(file) = lofty::read_from_path(path) else { return (fallback, String::new(), String::new(), None) };
    let length = Some(file.properties().duration().as_millis() as i64).filter(|ms| *ms > 0);
    let tags: Vec<&lofty::tag::Tag> = file.primary_tag().into_iter().chain(file.tags()).collect();
    let pick = |get: &dyn Fn(&lofty::tag::Tag) -> Option<String>| tags.iter().find_map(|t| get(t).map(|v| v.trim().to_string()).filter(|v| !v.is_empty()));
    let title = pick(&|t| t.title().map(|v| v.into_owned())).unwrap_or(fallback);
    let artist = pick(&|t| t.artist().map(|v| v.into_owned())).unwrap_or_default();
    let album = pick(&|t| t.album().map(|v| v.into_owned())).unwrap_or_default();
    (title, artist, album, length)
}

/// The front cover inside the file, or its first picture.
fn read_art(path: &Path) -> Option<(String, Vec<u8>)> {
    use lofty::{file::TaggedFileExt, picture::PictureType};
    let file = lofty::read_from_path(path).ok()?;
    let pictures: Vec<&lofty::picture::Picture> = file.tags().iter().flat_map(|t| t.pictures()).collect();
    let picture = pictures.iter().find(|p| p.pic_type() == PictureType::CoverFront).or(pictures.first())?;
    let kind = picture.mime_type().map(|m| m.as_str().to_string()).unwrap_or_else(|| "image/jpeg".into());
    Some((kind, picture.data().to_vec()))
}

#[derive(Serialize, Clone)]
struct ScanEvent { folder_id: i64, done: usize, total: usize, finished: bool }

/// Every audio file under `root`, however deep; hidden folders and files are left alone.
fn audio_files(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().starts_with('.') { continue; }
            if path.is_dir() { stack.push(path); }
            else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO.contains(&e.to_ascii_lowercase().as_str())) { found.push(path); }
        }
    }
    found.sort();
    found
}

/// Brings one folder's rows in line with the disk: new and changed files read, gone ones dropped.
fn scan(app: &AppHandle, folder_id: i64, root: &Path) -> Result<(), String> {
    let files = audio_files(root);
    let library = app.state::<Library>();
    let known: std::collections::HashMap<String, (i64, i64)> = {
        let db = library.0.lock().map_err(|e| e.to_string())?;
        let mut query = db.prepare("SELECT path, size, modified FROM local_tracks WHERE folder_id = ?1").map_err(|e| e.to_string())?;
        let rows = query.query_map([folder_id], |r| Ok((r.get::<_, String>(0)?, (r.get(1)?, r.get(2)?)))).map_err(|e| e.to_string())?;
        rows.flatten().collect()
    };
    let total = files.len();
    for (n, path) in files.iter().enumerate() {
        let meta = std::fs::metadata(path).ok();
        let size = meta.as_ref().map_or(0, |m| m.len() as i64);
        let modified = meta.and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
        let key = path.to_string_lossy().into_owned();
        if known.get(&key) != Some(&(size, modified)) {
            let (title, artist, album, length) = read_tags(path);
            let db = library.0.lock().map_err(|e| e.to_string())?;
            db.execute(
                "INSERT INTO local_tracks (id, folder_id, path, title, artist, album, duration_ms, size, modified)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(path) DO UPDATE SET title = ?4, artist = ?5, album = ?6, duration_ms = ?7, size = ?8, modified = ?9",
                params![local_id(path), folder_id, key, title, artist, album, length, size, modified],
            ).map_err(|e| e.to_string())?;
        }
        if n % 25 == 0 { let _ = app.emit("library-scan", ScanEvent { folder_id, done: n, total, finished: false }); }
    }
    let present: std::collections::HashSet<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
    let db = library.0.lock().map_err(|e| e.to_string())?;
    for gone in known.keys().filter(|k| !present.contains(*k)) {
        db.execute("DELETE FROM local_tracks WHERE path = ?1", [gone]).map_err(|e| e.to_string())?;
    }
    let _ = app.emit("library-scan", ScanEvent { folder_id, done: total, total, finished: true });
    Ok(())
}

fn scan_in_background(app: AppHandle, folder_id: i64, root: PathBuf) {
    std::thread::spawn(move || {
        if let Err(error) = scan(&app, folder_id, &root) { eprintln!("[library] scan {}: {error}", root.display()); }
    });
}

#[tauri::command]
pub async fn library_folders(library: State<'_, Library>) -> Result<Vec<Folder>, String> {
    let db = library.0.lock().map_err(|e| e.to_string())?;
    let mut query = db.prepare(
        "SELECT f.id, f.path, f.name, (SELECT COUNT(*) FROM local_tracks t WHERE t.folder_id = f.id) FROM folders f WHERE f.path != ?1 ORDER BY f.name COLLATE NOCASE"
    ).map_err(|e| e.to_string())?;
    let rows = query.query_map([LOOSE], |r| {
        let path: String = r.get(1)?;
        Ok(Folder { id: r.get(0)?, missing: !Path::new(&path).is_dir(), path, name: r.get(2)?, tracks: r.get(3)? })
    }).map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

/// Files dropped on their own belong to this hidden folder, so they have rows like any other.
const LOOSE: &str = ":dropped:";

#[derive(Serialize)]
pub struct Dropped { folders: Vec<String>, tracks: Vec<LocalTrack> }

/// What came in from Finder: the folders as they are, and every audio file as a song row, read
/// from its tags. Files already in a folder of the library keep the row they have.
#[tauri::command]
pub async fn library_drop(library: State<'_, Library>, paths: Vec<String>) -> Result<Dropped, String> {
    let mut folders = Vec::new();
    let mut files = Vec::new();
    for p in paths {
        let path = PathBuf::from(&p);
        if path.is_dir() { folders.push(p); }
        else if path.extension().and_then(|e| e.to_str()).is_some_and(|e| AUDIO.contains(&e.to_ascii_lowercase().as_str())) { files.push(path); }
    }
    let db = library.0.lock().map_err(|e| e.to_string())?;
    let mut tracks = Vec::new();
    if !files.is_empty() {
        db.execute("INSERT OR IGNORE INTO folders (path, name, added_at) VALUES (?1, '', strftime('%s','now'))", [LOOSE]).map_err(|e| e.to_string())?;
        let loose: i64 = db.query_row("SELECT id FROM folders WHERE path = ?1", [LOOSE], |r| r.get(0)).map_err(|e| e.to_string())?;
        for path in files {
            let key = path.to_string_lossy().into_owned();
            let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
            let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
            let (title, artist, album, length) = read_tags(&path);
            db.execute(
                "INSERT INTO local_tracks (id, folder_id, path, title, artist, album, duration_ms, size, modified)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(path) DO UPDATE SET title = ?4, artist = ?5, album = ?6, duration_ms = ?7, size = ?8, modified = ?9",
                params![local_id(&path), loose, key, title, artist, album, length, meta.len() as i64, modified],
            ).map_err(|e| e.to_string())?;
            let track = db.query_row("SELECT id, path, title, artist, album, duration_ms, folder_id FROM local_tracks WHERE path = ?1", [&key], |r| Ok(LocalTrack {
                id: r.get(0)?, path: r.get(1)?, title: r.get(2)?, artist: r.get(3)?, album: r.get(4)?, duration_ms: r.get(5)?, folder_id: r.get(6)?,
            })).map_err(|e| e.to_string())?;
            tracks.push(track);
        }
    }
    Ok(Dropped { folders, tracks })
}

/// Adds a folder the listener picked and reads it in the background.
#[tauri::command]
pub async fn library_add_folder(app: AppHandle, library: State<'_, Library>, path: String) -> Result<i64, String> {
    let root = PathBuf::from(&path);
    if !root.is_dir() { return Err("not a folder".into()); }
    let name = root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.clone());
    let id = {
        let db = library.0.lock().map_err(|e| e.to_string())?;
        db.execute("INSERT OR IGNORE INTO folders (path, name, added_at) VALUES (?1, ?2, ?3)", params![path, name, now()]).map_err(|e| e.to_string())?;
        db.query_row("SELECT id FROM folders WHERE path = ?1", [&path], |r| r.get(0)).map_err(|e| e.to_string())?
    };
    scan_in_background(app, id, root);
    Ok(id)
}

#[tauri::command]
pub async fn library_rescan(app: AppHandle, library: State<'_, Library>, folder_id: i64) -> Result<(), String> {
    let path: String = library.0.lock().map_err(|e| e.to_string())?
        .query_row("SELECT path FROM folders WHERE id = ?1", [folder_id], |r| r.get(0)).map_err(|e| e.to_string())?;
    scan_in_background(app, folder_id, PathBuf::from(path));
    Ok(())
}

/// Forgets a folder and its songs. The files on disk are not touched.
#[tauri::command]
pub async fn library_remove_folder(library: State<'_, Library>, folder_id: i64) -> Result<(), String> {
    let db = library.0.lock().map_err(|e| e.to_string())?;
    db.execute("DELETE FROM local_tracks WHERE folder_id = ?1", [folder_id]).map_err(|e| e.to_string())?;
    db.execute("DELETE FROM folders WHERE id = ?1", [folder_id]).map_err(|e| e.to_string())?;
    Ok(())
}

/// A folder's songs, or with `query` the songs in every folder whose name, artist or album match.
#[tauri::command]
pub async fn library_tracks(library: State<'_, Library>, folder_id: Option<i64>, query: Option<String>) -> Result<Vec<LocalTrack>, String> {
    let db = library.0.lock().map_err(|e| e.to_string())?;
    let pattern = query.map(|q| format!("%{}%", q.trim().replace('%', "\\%").replace('_', "\\_")));
    let mut statement = db.prepare(
        "SELECT id, path, title, artist, album, duration_ms, folder_id FROM local_tracks
         WHERE (?1 IS NULL OR folder_id = ?1)
           AND (?2 IS NULL OR title LIKE ?2 ESCAPE '\\' OR artist LIKE ?2 ESCAPE '\\' OR album LIKE ?2 ESCAPE '\\')
         ORDER BY artist COLLATE NOCASE, title COLLATE NOCASE LIMIT 5000"
    ).map_err(|e| e.to_string())?;
    let rows = statement.query_map(params![folder_id, pattern], |r| Ok(LocalTrack {
        id: r.get(0)?, path: r.get(1)?, title: r.get(2)?, artist: r.get(3)?, album: r.get(4)?, duration_ms: r.get(5)?, folder_id: r.get(6)?,
    })).map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

/// Which of these songs have stems ready and which have been analysed, for the row tags.
#[derive(Serialize)]
pub struct Known { stems: Vec<String>, analysed: Vec<String> }

#[tauri::command]
pub async fn library_known(library: State<'_, Library>) -> Result<Known, String> {
    let db = library.0.lock().map_err(|e| e.to_string())?;
    let list = |sql: &str| -> Result<Vec<String>, String> {
        let mut q = db.prepare(sql).map_err(|e| e.to_string())?;
        let rows = q.query_map([], |r| r.get(0)).map_err(|e| e.to_string())?;
        Ok(rows.flatten().collect())
    };
    // Only stems that are still there: older versions kept them in the cache, which the system clears.
    let stems = {
        let mut q = db.prepare("SELECT track_id, dir FROM stems").map_err(|e| e.to_string())?;
        let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).map_err(|e| e.to_string())?;
        rows.flatten().filter(|(_, dir)| Path::new(dir).is_dir()).map(|(id, _)| id).collect()
    };
    Ok(Known { stems, analysed: list("SELECT track_id FROM analysis")? })
}

/// Records that `track_id` has stems in `dir`, for its S tag and its next load.
pub fn remember_stems(app: &AppHandle, track_id: &str, dir: &Path) {
    let library = app.state::<Library>();
    let Ok(db) = library.0.lock() else { return };
    let _ = db.execute("INSERT OR REPLACE INTO stems (track_id, dir, made_at) VALUES (?1, ?2, ?3)", params![track_id, dir.to_string_lossy(), now()]);
    let _ = app.emit("library-known", ());
}

/// Forgets one song's stems and deletes their files.
#[tauri::command]
pub async fn stems_clear(app: AppHandle, track: String) -> Result<(), String> {
    let dir: Option<String> = {
        let library = app.state::<Library>();
        let db = library.0.lock().map_err(|e| e.to_string())?;
        let dir = db.query_row("SELECT dir FROM stems WHERE track_id = ?1", [&track], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        db.execute("DELETE FROM stems WHERE track_id = ?1", [&track]).map_err(|e| e.to_string())?;
        dir
    };
    // Only a stem folder is ever removed, whatever the row says.
    if let Some(dir) = dir.map(PathBuf::from).filter(|d| d.extension().is_some_and(|e| e == "htdemucs")) { let _ = std::fs::remove_dir_all(dir); }
    let _ = app.emit("library-known", ());
    Ok(())
}

pub fn forget_all_stems(app: &AppHandle) {
    let library = app.state::<Library>();
    if let Ok(db) = library.0.lock() { let _ = db.execute("DELETE FROM stems", []); }
    let _ = app.emit("library-known", ());
}

pub fn stems_dir(app: &AppHandle, track_id: &str) -> Option<PathBuf> {
    let library = app.state::<Library>();
    let db = library.0.lock().ok()?;
    let dir: Option<String> = db.query_row("SELECT dir FROM stems WHERE track_id = ?1", [track_id], |r| r.get(0)).optional().ok()?;
    dir.map(PathBuf::from).filter(|d| d.is_dir())
}

pub fn save_analysis(app: &AppHandle, track_id: &str, data: &serde_json::Value, version: i64) {
    let library = app.state::<Library>();
    let Ok(db) = library.0.lock() else { return };
    let _ = db.execute("INSERT OR REPLACE INTO analysis (track_id, data, version, made_at) VALUES (?1, ?2, ?3, ?4)", params![track_id, data.to_string(), version, now()]);
    let _ = app.emit("library-known", ());
}

pub fn forget_all_analysis(app: &AppHandle) {
    let library = app.state::<Library>();
    if let Ok(db) = library.0.lock() { let _ = db.execute("DELETE FROM analysis", []); }
    let _ = app.emit("library-known", ());
}

/// What the analysis found for these songs, as the web's analysis route returns it.
#[tauri::command]
pub async fn library_analysis(library: State<'_, Library>, ids: Vec<String>) -> Result<std::collections::HashMap<String, serde_json::Value>, String> {
    let db = library.0.lock().map_err(|e| e.to_string())?;
    let mut out = std::collections::HashMap::new();
    for id in ids {
        let data: Option<String> = db.query_row("SELECT data FROM analysis WHERE track_id = ?1", [&id], |r| r.get(0)).optional().map_err(|e| e.to_string())?;
        if let Some(value) = data.and_then(|d| serde_json::from_str(&d).ok()) { out.insert(id, value); }
    }
    Ok(out)
}

/// One song's saved analysis, for the decks' grid and AutoMix.
pub fn analysis_of(app: &AppHandle, id: &str) -> Option<serde_json::Value> {
    let data: String = app.state::<Library>().0.lock().ok()?
        .query_row("SELECT data FROM analysis WHERE track_id = ?1", [id], |r| r.get(0)).optional().ok()??;
    serde_json::from_str(&data).ok()
}

/// The cover inside a local file, for its row and deck.
pub fn local_art(app: &AppHandle, id: &str) -> Option<(String, Vec<u8>)> {
    let path: String = app.state::<Library>().0.lock().ok()?
        .query_row("SELECT path FROM local_tracks WHERE id = ?1", [id], |r| r.get(0)).optional().ok()??;
    let path = PathBuf::from(path);
    read_art(&path).or_else(|| decode::embedded_art(std::fs::read(path).ok()?))
}

/// The file behind a local song id, for the decks.
pub fn local_path(app: &AppHandle, id: &str) -> Option<PathBuf> {
    let path: String = app.state::<Library>().0.lock().ok()?
        .query_row("SELECT path FROM local_tracks WHERE id = ?1", [id], |r| r.get(0)).optional().ok()??;
    Some(PathBuf::from(path))
}

/// Playlists kept on this computer: any song the console can show, catalog or local, in the
/// order it was added. Each row keeps the song as the page gave it.
#[derive(Serialize)]
pub struct Playlist { id: i64, name: String, tracks: i64 }

#[tauri::command]
pub async fn playlists_list(library: State<'_, Library>) -> Result<Vec<Playlist>, String> {
    let db = library.0.lock().map_err(|e| e.to_string())?;
    let mut query = db.prepare(
        "SELECT p.id, p.name, (SELECT COUNT(*) FROM playlist_tracks t WHERE t.playlist_id = p.id) FROM playlists p ORDER BY p.name COLLATE NOCASE"
    ).map_err(|e| e.to_string())?;
    let rows = query.query_map([], |r| Ok(Playlist { id: r.get(0)?, name: r.get(1)?, tracks: r.get(2)? })).map_err(|e| e.to_string())?;
    Ok(rows.flatten().collect())
}

fn playlist_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() { return Err("a playlist needs a name".into()); }
    Ok(name.chars().take(120).collect())
}

#[tauri::command]
pub async fn playlist_create(app: AppHandle, library: State<'_, Library>, name: String) -> Result<i64, String> {
    let id = {
        let db = library.0.lock().map_err(|e| e.to_string())?;
        db.execute("INSERT INTO playlists (name, created_at) VALUES (?1, ?2)", params![playlist_name(&name)?, now()]).map_err(|e| e.to_string())?;
        db.last_insert_rowid()
    };
    let _ = app.emit("playlists", ());
    Ok(id)
}

#[tauri::command]
pub async fn playlist_rename(app: AppHandle, library: State<'_, Library>, id: i64, name: String) -> Result<(), String> {
    library.0.lock().map_err(|e| e.to_string())?
        .execute("UPDATE playlists SET name = ?2 WHERE id = ?1", params![id, playlist_name(&name)?]).map_err(|e| e.to_string())?;
    let _ = app.emit("playlists", ());
    Ok(())
}

/// Forgets a playlist. Its songs, their files and downloads are not touched.
#[tauri::command]
pub async fn playlist_delete(app: AppHandle, library: State<'_, Library>, id: i64) -> Result<(), String> {
    {
        let db = library.0.lock().map_err(|e| e.to_string())?;
        db.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1", [id]).map_err(|e| e.to_string())?;
        db.execute("DELETE FROM playlists WHERE id = ?1", [id]).map_err(|e| e.to_string())?;
    }
    let _ = app.emit("playlists", ());
    Ok(())
}

#[tauri::command]
pub async fn playlist_tracks(library: State<'_, Library>, id: i64) -> Result<Vec<serde_json::Value>, String> {
    let db = library.0.lock().map_err(|e| e.to_string())?;
    let mut query = db.prepare("SELECT data FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position").map_err(|e| e.to_string())?;
    let rows = query.query_map([id], |r| r.get::<_, String>(0)).map_err(|e| e.to_string())?;
    Ok(rows.flatten().filter_map(|data| serde_json::from_str(&data).ok()).collect())
}

/// Adds songs at the end; one already in the playlist stays where it is. Returns how many went in.
#[tauri::command]
pub async fn playlist_add(app: AppHandle, library: State<'_, Library>, id: i64, tracks: Vec<serde_json::Value>) -> Result<usize, String> {
    let added = {
        let db = library.0.lock().map_err(|e| e.to_string())?;
        let known: i64 = db.query_row("SELECT COUNT(*) FROM playlists WHERE id = ?1", [id], |r| r.get(0)).map_err(|e| e.to_string())?;
        if known == 0 { return Err("no such playlist".into()); }
        let mut next: i64 = db.query_row("SELECT COALESCE(MAX(position), 0) FROM playlist_tracks WHERE playlist_id = ?1", [id], |r| r.get(0)).map_err(|e| e.to_string())?;
        let mut added = 0;
        for track in tracks {
            let Some(track_id) = track.get("id").and_then(|v| v.as_str()).filter(|v| !v.is_empty()) else { continue };
            next += 1;
            added += db.execute("INSERT OR IGNORE INTO playlist_tracks (playlist_id, track_id, position, data) VALUES (?1, ?2, ?3, ?4)",
                params![id, track_id, next, track.to_string()]).map_err(|e| e.to_string())?;
        }
        added
    };
    let _ = app.emit("playlists", ());
    Ok(added)
}

#[tauri::command]
pub async fn playlist_remove(app: AppHandle, library: State<'_, Library>, id: i64, track_ids: Vec<String>) -> Result<(), String> {
    {
        let db = library.0.lock().map_err(|e| e.to_string())?;
        for track_id in track_ids {
            db.execute("DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND track_id = ?2", params![id, track_id]).map_err(|e| e.to_string())?;
        }
    }
    let _ = app.emit("playlists", ());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_stable_and_finds_only_audio() {
        assert_eq!(local_id(Path::new("/a/b.mp3")), local_id(Path::new("/a/b.mp3")));
        assert_ne!(local_id(Path::new("/a/b.mp3")), local_id(Path::new("/a/c.mp3")));
        let dir = std::env::temp_dir().join(format!("cassett-scan-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        for f in ["one.MP3", "inner/two.flac", "notes.txt", ".hidden/three.mp3", "._four.mp3"] { std::fs::write(dir.join(f), b"x").unwrap(); }
        let names: Vec<String> = audio_files(&dir).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec!["two.flac", "one.MP3"]);
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// The features this computer worked out for any of `ids` (tempo, key, energy, loudness), by id.
pub fn local_features(app: &AppHandle, ids: &[String]) -> std::collections::HashMap<String, serde_json::Value> {
    let mut out = std::collections::HashMap::new();
    let library = app.state::<Library>();
    let Ok(db) = library.0.lock() else { return out };
    for chunk in ids.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let Ok(mut query) = db.prepare(&format!("SELECT track_id, data FROM analysis WHERE track_id IN ({marks})")) else { continue };
        let rows = query.query_map(rusqlite::params_from_iter(chunk.iter()), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)));
        for (id, data) in rows.into_iter().flatten().flatten() {
            if let Some(features) = serde_json::from_str::<serde_json::Value>(&data).ok().and_then(|v| v.get("features").cloned()) {
                out.insert(id, features);
            }
        }
    }
    out
}
