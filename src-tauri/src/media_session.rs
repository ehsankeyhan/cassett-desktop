//! The system's Now Playing (macOS Control Center, media keys; Windows' media overlay), fed by the
//! page's `navigator.mediaSession` through `src/media-session.ts`. The web view's own media
//! session does not reach the system, and it cannot speak for a song another device is playing.
//!
//! Every call runs on the main thread, where the controls live.

use serde::Deserialize;
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};
use std::cell::RefCell;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};

#[derive(Deserialize, Clone, PartialEq, Default)]
#[serde(rename_all = "camelCase")]
pub struct Now {
    title: Option<String>,
    artist: Option<String>,
    album: Option<String>,
    artwork: Option<String>,
    duration: Option<f64>,
    /// "playing", "paused" or "none".
    state: String,
    position: Option<f64>,
}

struct Controls { controls: MediaControls, shown: Option<Now> }

thread_local! {
    static CONTROLS: RefCell<Option<Controls>> = const { RefCell::new(None) };
}

fn action(app: &AppHandle, event: MediaControlEvent) {
    let (name, seconds) = match event {
        MediaControlEvent::Play => ("play", None),
        MediaControlEvent::Pause => ("pause", None),
        MediaControlEvent::Toggle => ("toggle", None),
        MediaControlEvent::Next => ("nexttrack", None),
        MediaControlEvent::Previous => ("previoustrack", None),
        MediaControlEvent::Stop => ("stop", None),
        MediaControlEvent::Seek(SeekDirection::Forward) => ("seekforward", None),
        MediaControlEvent::Seek(SeekDirection::Backward) => ("seekbackward", None),
        MediaControlEvent::SeekBy(SeekDirection::Forward, by) => ("seekforward", Some(by.as_secs_f64())),
        MediaControlEvent::SeekBy(SeekDirection::Backward, by) => ("seekbackward", Some(by.as_secs_f64())),
        MediaControlEvent::SetPosition(MediaPosition(at)) => ("seekto", Some(at.as_secs_f64())),
        MediaControlEvent::Raise => {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
            }
            return;
        }
        _ => return,
    };
    let _ = app.emit("media-session-action", serde_json::json!({ "action": name, "seconds": seconds }));
}

fn create(app: &AppHandle) -> Option<MediaControls> {
    #[cfg(windows)]
    let hwnd = app.get_webview_window("main").and_then(|w| w.hwnd().ok()).map(|h| h.0 as *mut std::ffi::c_void);
    #[cfg(not(windows))]
    let hwnd = None;
    let mut controls = MediaControls::new(PlatformConfig { display_name: "Cassett", dbus_name: "cassett", hwnd }).ok()?;
    let handle = app.clone();
    controls.attach(move |event| action(&handle, event)).ok()?;
    Some(controls)
}

fn show(app: &AppHandle, now: Now) {
    CONTROLS.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            if now.state == "none" { return; }
            match create(app) { Some(controls) => *cell = Some(Controls { controls, shown: None }), None => return }
        }
        let Some(c) = cell.as_mut() else { return };
        let old = c.shown.take().unwrap_or_default();
        let song_changed = old.title != now.title || old.artist != now.artist || old.album != now.album
            || old.artwork != now.artwork || old.duration.map(f64::to_bits) != now.duration.map(f64::to_bits);
        if song_changed {
            let _ = c.controls.set_metadata(MediaMetadata {
                title: now.title.as_deref(),
                artist: now.artist.as_deref(),
                album: now.album.as_deref(),
                cover_url: now.artwork.as_deref(),
                duration: now.duration.filter(|d| d.is_finite() && *d > 0.0).map(Duration::from_secs_f64),
            });
        }
        let progress = now.position.filter(|p| p.is_finite() && *p >= 0.0).map(|p| MediaPosition(Duration::from_secs_f64(p)));
        let _ = c.controls.set_playback(match now.state.as_str() {
            "playing" => MediaPlayback::Playing { progress },
            "paused" => MediaPlayback::Paused { progress },
            _ => MediaPlayback::Stopped,
        });
        c.shown = Some(now);
    });
}

/// The whole picture each time; only what changed reaches the system.
#[tauri::command]
pub fn media_session_update(app: AppHandle, now: Now) {
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || show(&handle, now));
}
