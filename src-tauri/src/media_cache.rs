//! Audio for the `<audio>` elements. A custom scheme cannot stream, so a plain proxy would hold each
//! answer until the whole file had arrived and playback would stall mid-song. Each song downloads
//! once in the background, and range requests are answered from what has arrived so far.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const KEEP_SONGS: usize = 6;
/// Enough to start playing without waiting for more.
const MIN_READY: u64 = 256 * 1024;
/// Short answers keep the element coming back as bytes arrive.
const MAX_ANSWER: u64 = 4 * 1024 * 1024;
/// A seek further ahead than this goes to the server rather than waiting for the download.
const MAX_WAIT_AHEAD: u64 = 768 * 1024;
const GIVE_UP: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(15);

pub struct Song {
    bytes: Mutex<Vec<u8>>,
    total: AtomicU64,
    done: AtomicBool,
    failed: AtomicU16,
}

pub enum Answer {
    Bytes { body: Vec<u8>, start: u64, total: u64 },
    /// Too far ahead of the download: fetch this range directly.
    Direct { start: u64, end: u64 },
    Failed(u16),
}

fn songs() -> &'static Mutex<VecDeque<(String, Arc<Song>)>> {
    static SONGS: OnceLock<Mutex<VecDeque<(String, Arc<Song>)>>> = OnceLock::new();
    SONGS.get_or_init(Default::default)
}

fn song(path: &str) -> Arc<Song> {
    let mut list = songs().lock().expect("media cache");
    if let Some((_, found)) = list.iter().find(|(p, _)| p == path) {
        return found.clone();
    }
    let new = Arc::new(Song { bytes: Mutex::default(), total: AtomicU64::new(0), done: AtomicBool::new(false), failed: AtomicU16::new(0) });
    list.push_back((path.to_owned(), new.clone()));
    if list.len() > KEEP_SONGS { list.pop_front(); }
    let (task, path) = (new.clone(), path.to_owned());
    tauri::async_runtime::spawn(async move {
        match crate::api_proxy::start_range_download(&path, 0).await {
            Ok(mut response) => {
                task.total.store(response.content_length().unwrap_or(0), SeqCst);
                // Dropped from the list and no reader left: stop spending the data.
                while Arc::strong_count(&task) > 1 {
                    match response.chunk().await {
                        Ok(Some(chunk)) => task.bytes.lock().expect("song").extend_from_slice(&chunk),
                        Ok(None) => { task.done.store(true, SeqCst); return; }
                        Err(_) => { task.failed.store(502, SeqCst); forget(&path); return; }
                    }
                }
            }
            Err(error) => {
                let status = error.strip_prefix("audio ").and_then(|s| s.split(' ').next()).and_then(|s| s.parse().ok()).unwrap_or(502);
                task.failed.store(status, SeqCst);
                forget(&path);
            }
        }
    });
    new
}

/// A failed song must not stay failed: the next request tries again.
fn forget(path: &str) {
    songs().lock().expect("media cache").retain(|(p, _)| p != path);
}

pub async fn read(path: &str, start: u64, end: Option<u64>) -> Answer {
    let entry = song(path);
    let began = std::time::Instant::now();
    loop {
        let failed = entry.failed.load(SeqCst);
        if failed != 0 { return Answer::Failed(failed); }
        let done = entry.done.load(SeqCst);
        let have = entry.bytes.lock().expect("song").len() as u64;
        let total = entry.total.load(SeqCst);
        let known = if done { have } else { total };
        let wanted = end.map_or(MIN_READY, |e| (e + 1).saturating_sub(start)).min(MIN_READY);
        let target = if known > 0 { (start + wanted).min(known) } else { start + wanted };
        if have >= target && (have > start || done) {
            if have <= start { return Answer::Bytes { body: Vec::new(), start, total: known }; }
            let stop = end.map_or(have, |e| (e + 1).min(have)).min(start + MAX_ANSWER);
            let body = entry.bytes.lock().expect("song")[start as usize..stop as usize].to_vec();
            return Answer::Bytes { body, start, total: known };
        }
        if start > have + MAX_WAIT_AHEAD {
            return Answer::Direct { start, end: end.unwrap_or(start + MAX_ANSWER - 1).min(start + MAX_ANSWER - 1) };
        }
        if began.elapsed() > GIVE_UP { return Answer::Failed(504); }
        tokio::time::sleep(POLL).await;
    }
}
