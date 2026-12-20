//! Updates, as the phone and TV apps get them: Cassett's `/api/app/config` (platform `desktop`)
//! says whether there is a newer version, from the `AppUpdate` table. If there is, the system's own
//! dialog offers it; the new build downloads in the background (signed, from the manifest CI
//! publishes next to the installers), and a second dialog offers to restart into it.
//! Checked at every launch, and from Cassett → Check for Updates.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use tauri::{AppHandle, Emitter};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
use tauri_plugin_updater::UpdaterExt;

const CONFIG: &str = "https://cassett.app/api/app/config";
pub const PLATFORM: &str = "desktop";

/// One check at a time: a launch check and a menu click do not open two dialogs.
static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Deserialize, Default, Clone)]
#[serde(rename_all = "camelCase")]
struct UpdateBlock {
    #[serde(default)]
    uptodate: bool,
    #[serde(default)]
    force_update: bool,
    current_version: Option<String>,
    description: Option<String>,
}

#[derive(Deserialize)]
struct ConfigResponse { #[serde(default)] update: UpdateBlock }

struct Words { available: &'static str, required: &'static str, body: &'static str, update: &'static str, later: &'static str,
    downloading: &'static str, ready: &'static str, ready_body: &'static str, restart: &'static str, current: &'static str,
    current_body: &'static str, failed: &'static str, ok: &'static str }

const EN: Words = Words {
    available: "A new version of Cassett is available", required: "Cassett needs to update",
    body: "Cassett {version} is ready to download. You can keep listening while it downloads.",
    update: "Update", later: "Later", downloading: "Downloading the update…",
    ready: "Update ready", ready_body: "Restart Cassett to finish updating.", restart: "Restart Now",
    current: "You're up to date", current_body: "Cassett {version} is the newest version.",
    failed: "The update could not be downloaded. Please try again later.", ok: "OK",
};
const FA: Words = Words {
    available: "نسخه جدید کاست آماده است", required: "کاست باید به‌روز بشه",
    body: "کاست {version} آماده دانلوده. موقع دانلود می‌تونی به گوش دادن ادامه بدی.",
    update: "به‌روزرسانی", later: "بعداً", downloading: "در حال دانلود به‌روزرسانی…",
    ready: "به‌روزرسانی آماده است", ready_body: "برای تموم شدن به‌روزرسانی، کاست رو دوباره باز کن.", restart: "راه‌اندازی مجدد",
    current: "کاست به‌روزه", current_body: "کاست {version} جدیدترین نسخه است.",
    failed: "دانلود به‌روزرسانی انجام نشد. بعداً دوباره امتحان کن.", ok: "باشه",
};

static LOCALE_FA: AtomicBool = AtomicBool::new(false);
pub fn set_locale(locale: &str) { LOCALE_FA.store(locale == "fa", SeqCst); }
fn words() -> &'static Words { if LOCALE_FA.load(SeqCst) { &FA } else { &EN } }

/// What the window draws its brand dot (Profile) and its Settings "Check for update" row from.
/// Kept after the dialog is closed: "Later" hides the dialog, not the news.
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus { pub available: bool, pub version: Option<String>, pub current: String, pub force: bool }

static STATUS: std::sync::Mutex<Option<UpdateStatus>> = std::sync::Mutex::new(None);
pub const STATUS_EVENT: &str = "update-status";

fn publish(app: &AppHandle, block: &UpdateBlock, mine: &str) -> bool {
    let available = !block.uptodate && block.current_version.as_deref().is_some_and(|v| is_newer(v, mine));
    let status = UpdateStatus { available, version: block.current_version.clone(), current: mine.to_string(), force: block.force_update };
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(status.clone());
    let _ = app.emit(STATUS_EVENT, status);
    available
}

/// Debug builds only: `CASSETT_FORCE_UPDATE=1` pretends Cassett offers 9.9.9.
fn debug_override(block: UpdateBlock) -> UpdateBlock {
    if cfg!(debug_assertions) && std::env::var("CASSETT_FORCE_UPDATE").is_ok_and(|v| v == "1") {
        return UpdateBlock { uptodate: false, force_update: false, current_version: Some("9.9.9".into()), description: block.description.or(Some("Debug: forced update".into())) };
    }
    block
}

/// Asks Cassett, then the user. `manual` also says so when there is nothing new.
pub fn check(app: AppHandle, manual: bool) {
    if BUSY.swap(true, SeqCst) { return; }
    tauri::async_runtime::spawn(async move {
        run(&app, manual).await;
        BUSY.store(false, SeqCst);
    });
}

async fn run(app: &AppHandle, manual: bool) {
    let w = words();
    let mine = app.package_info().version.to_string();
    let block = match ask_cassett(&mine).await {
        Ok(block) => debug_override(block),
        Err(_) => { if manual { tell(app, w.failed, None); } return; }
    };
    if !publish(app, &block, &mine) {
        if manual { tell(app, w.current, Some(&w.current_body.replace("{version}", &mine))); }
        return;
    }
    let version = block.current_version.unwrap_or_default();
    let mut body = w.body.replace("{version}", &version);
    if let Some(notes) = block.description.filter(|d| !d.trim().is_empty()) { body = format!("{body}\n\n{notes}"); }
    let title = if block.force_update { w.required } else { w.available };
    if !confirm(app, title, &body, w.update, w.later).await { return; }

    // The signed build, from the manifest CI publishes beside the installers.
    let update = match app.updater() {
        Ok(updater) => match updater.check().await { Ok(Some(update)) => update, _ => { tell(app, w.failed, None); return; } },
        Err(_) => { tell(app, w.failed, None); return; }
    };
    notify(app, w.downloading);
    let bytes = match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => bytes,
        Err(_) => { tell(app, w.failed, None); return; }
    };
    if !confirm(app, w.ready, w.ready_body, w.restart, w.later).await {
        // Installed on the next quit instead: keep the bytes for then.
        *PENDING.lock().unwrap_or_else(|e| e.into_inner()) = Some((update, bytes));
        return;
    }
    install_and_restart(app, update, bytes);
}

/// A downloaded update the user put off: installed when the app quits.
type Pending = (tauri_plugin_updater::Update, Vec<u8>);
static PENDING: std::sync::Mutex<Option<Pending>> = std::sync::Mutex::new(None);

pub fn install_pending_on_exit() {
    if let Some((update, bytes)) = PENDING.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = update.install(bytes);
    }
}

fn install_and_restart(app: &AppHandle, update: tauri_plugin_updater::Update, bytes: Vec<u8>) {
    // On Windows the installer takes over and closes the app; on macOS the bundle is replaced.
    if update.install(bytes).is_ok() { app.restart(); }
    tell(app, words().failed, None);
}

async fn ask_cassett(version: &str) -> Result<UpdateBlock, String> {
    let response = reqwest::Client::new()
        .get(CONFIG)
        .query(&[("platform", PLATFORM), ("userVersion", version), ("policyVersion", "2")])
        .timeout(std::time::Duration::from_secs(15))
        .send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() { return Err(format!("HTTP {}", response.status())); }
    let body = response.bytes().await.map_err(|e| e.to_string())?;
    Ok(serde_json::from_slice::<ConfigResponse>(&body).map_err(|e| e.to_string())?.update)
}

/// Dotted versions compared number by number ("0.10.0" is newer than "0.9.3").
fn is_newer(candidate: &str, current: &str) -> bool {
    let parse = |v: &str| v.trim_start_matches('v').split(['.', '-', '+']).take(3).map(|p| p.parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    parse(candidate) > parse(current)
}

async fn confirm(app: &AppHandle, title: &str, body: &str, yes: &str, no: &str) -> bool {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog().message(body).title(title).kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCancelCustom(yes.into(), no.into()))
        .show(move |answer| { let _ = tx.send(answer); });
    rx.await.unwrap_or(false)
}

fn tell(app: &AppHandle, title: &str, body: Option<&str>) {
    app.dialog().message(body.unwrap_or(title)).title(title).kind(MessageDialogKind::Info)
        .buttons(MessageDialogButtons::OkCustom(words().ok.into())).show(|_| {});
}

fn notify(app: &AppHandle, text: &str) {
    use tauri_plugin_notification::NotificationExt;
    let _ = app.notification().builder().title("Cassett").body(text).show();
}

#[tauri::command]
pub fn update_check(app: AppHandle, manual: bool) { check(app, manual); }

/// The last answer, or a quiet fresh one (no dialog) when there is none yet.
#[tauri::command]
pub async fn update_status(app: AppHandle) -> UpdateStatus {
    if let Some(status) = STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone() { return status; }
    let mine = app.package_info().version.to_string();
    match ask_cassett(&mine).await {
        Ok(block) => { publish(&app, &debug_override(block), &mine); STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default() }
        Err(_) => UpdateStatus { current: mine, ..Default::default() },
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn versions_compare_by_number() {
        assert!(super::is_newer("0.10.0", "0.9.3"));
        assert!(super::is_newer("1.0.0", "0.99.99"));
        assert!(!super::is_newer("0.1.0", "0.1.0"));
        assert!(!super::is_newer("0.1.0", "0.2.0"));
    }
}
