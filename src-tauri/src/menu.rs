//! The menu bar, laid out as Spotify's: Cassett, File, Edit, View, Playback, Window, Help.
//! Items the window can do itself (edit, zoom, full screen, quit) are handled here; the rest go
//! to the page as a `menu` event with the item's id, where the player and the router act on them.

use tauri::menu::{AboutMetadata, CheckMenuItem, Menu, MenuBuilder, MenuItem, PredefinedMenuItem, Submenu, SubmenuBuilder};
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The menu's words in the app's language, read from the cookie the page keeps.
struct Words {
    about: &'static str, settings: &'static str, updates: &'static str, language: &'static str, log_out: &'static str,
    file: &'static str, search: &'static str, downloads: &'static str, dj: &'static str, add_folder: &'static str,
    edit: &'static str, view: &'static str, actual: &'static str, zoom_in: &'static str, zoom_out: &'static str,
    back: &'static str, forward: &'static str,
    playback: &'static str, play: &'static str, next: &'static str, previous: &'static str, seek_forward: &'static str,
    seek_backward: &'static str, shuffle: &'static str, repeat: &'static str, volume_up: &'static str, volume_down: &'static str, mute: &'static str,
    window: &'static str, help: &'static str, website: &'static str, support: &'static str,
}

const EN: Words = Words {
    about: "About Cassett", settings: "Settings…", updates: "Check for Updates…", language: "Language", log_out: "Log Out",
    file: "File", search: "Search", downloads: "Downloads", dj: "DJ", add_folder: "Add Music Folder…",
    edit: "Edit", view: "View", actual: "Actual Size", zoom_in: "Zoom In", zoom_out: "Zoom Out", back: "Go Back", forward: "Go Forward",
    playback: "Playback", play: "Play / Pause", next: "Next", previous: "Previous", seek_forward: "Seek Forward", seek_backward: "Seek Backward",
    shuffle: "Shuffle", repeat: "Repeat", volume_up: "Volume Up", volume_down: "Volume Down", mute: "Mute",
    window: "Window", help: "Help", website: "Cassett Website", support: "Contact Support",
};

const FA: Words = Words {
    about: "درباره کاست", settings: "تنظیمات…", updates: "بررسی به‌روزرسانی…", language: "زبان", log_out: "خروج از حساب",
    file: "فایل", search: "جستجو", downloads: "دانلودها", dj: "دی‌جی", add_folder: "افزودن پوشه موسیقی…",
    edit: "ویرایش", view: "نما", actual: "اندازه واقعی", zoom_in: "بزرگ‌نمایی", zoom_out: "کوچک‌نمایی", back: "برگشت", forward: "جلو",
    playback: "پخش", play: "پخش / توقف", next: "بعدی", previous: "قبلی", seek_forward: "جلو بردن", seek_backward: "عقب بردن",
    shuffle: "شافل", repeat: "تکرار", volume_up: "افزایش صدا", volume_down: "کاهش صدا", mute: "بی‌صدا",
    window: "پنجره", help: "راهنما", website: "وبسایت کاست", support: "تماس با پشتیبانی",
};

/// Ids the page acts on (see src/menu-bridge.tsx).
pub const PAGE_ACTIONS: [&str; 16] = [
    "settings", "log-out", "search", "downloads", "dj", "add-folder", "back", "forward",
    "play", "next", "previous", "seek-forward", "seek-backward", "shuffle", "repeat", "mute",
];

fn item<R: Runtime>(app: &AppHandle<R>, id: &str, text: &str, accel: Option<&str>) -> tauri::Result<MenuItem<R>> {
    MenuItem::with_id(app, id, text, true, accel)
}

pub fn build<R: Runtime>(app: &AppHandle<R>, locale: &str) -> tauri::Result<Menu<R>> {
    let w = if locale == "fa" { &FA } else { &EN };
    let version = app.package_info().version.to_string();
    let about = AboutMetadata { name: Some("Cassett".into()), version: Some(version), website: Some("https://cassett.app".into()), ..Default::default() };

    let language = SubmenuBuilder::new(app, w.language)
        .item(&CheckMenuItem::with_id(app, "lang-en", "English", true, locale != "fa", None::<&str>)?)
        .item(&CheckMenuItem::with_id(app, "lang-fa", "فارسی", true, locale == "fa", None::<&str>)?)
        .build()?;

    let app_menu: Submenu<R> = SubmenuBuilder::new(app, "Cassett")
        .item(&PredefinedMenuItem::about(app, Some(w.about), Some(about))?)
        .item(&item(app, "check-updates", w.updates, None)?)
        .separator()
        .item(&item(app, "settings", w.settings, Some("CmdOrCtrl+,"))?)
        .item(&language)
        .separator()
        .item(&item(app, "log-out", w.log_out, Some("CmdOrCtrl+Shift+W"))?)
        .separator()
        .services()
        .separator()
        .hide()
        .hide_others()
        .show_all()
        .separator()
        .quit()
        .build()?;

    let file = SubmenuBuilder::new(app, w.file)
        .item(&item(app, "search", w.search, Some("CmdOrCtrl+L"))?)
        .item(&item(app, "downloads", w.downloads, Some("CmdOrCtrl+Shift+D"))?)
        .item(&item(app, "dj", w.dj, Some("CmdOrCtrl+D"))?)
        .separator()
        .item(&item(app, "add-folder", w.add_folder, Some("CmdOrCtrl+O"))?)
        .separator()
        .close_window()
        .build()?;

    let edit = SubmenuBuilder::new(app, w.edit)
        .undo().redo().separator().cut().copy().paste().select_all()
        .build()?;

    let view = SubmenuBuilder::new(app, w.view)
        .item(&item(app, "zoom-reset", w.actual, Some("CmdOrCtrl+0"))?)
        .item(&item(app, "zoom-in", w.zoom_in, Some("CmdOrCtrl+="))?)
        .item(&item(app, "zoom-out", w.zoom_out, Some("CmdOrCtrl+-"))?)
        .separator()
        .item(&item(app, "back", w.back, Some("Alt+CmdOrCtrl+Left"))?)
        .item(&item(app, "forward", w.forward, Some("Alt+CmdOrCtrl+Right"))?)
        .separator()
        .fullscreen()
        .build()?;

    // Space is left to the page (it would steal it from text boxes as a menu shortcut).
    let playback = SubmenuBuilder::new(app, w.playback)
        .item(&item(app, "play", w.play, None)?)
        .separator()
        .item(&item(app, "next", w.next, Some("CmdOrCtrl+Right"))?)
        .item(&item(app, "previous", w.previous, Some("CmdOrCtrl+Left"))?)
        .item(&item(app, "seek-forward", w.seek_forward, Some("Shift+CmdOrCtrl+Right"))?)
        .item(&item(app, "seek-backward", w.seek_backward, Some("Shift+CmdOrCtrl+Left"))?)
        .separator()
        .item(&item(app, "shuffle", w.shuffle, Some("CmdOrCtrl+S"))?)
        .item(&item(app, "repeat", w.repeat, Some("CmdOrCtrl+R"))?)
        .separator()
        .item(&item(app, "volume-up", w.volume_up, Some("CmdOrCtrl+Up"))?)
        .item(&item(app, "volume-down", w.volume_down, Some("CmdOrCtrl+Down"))?)
        .item(&item(app, "mute", w.mute, Some("Shift+CmdOrCtrl+Down"))?)
        .build()?;

    let window = SubmenuBuilder::new(app, w.window)
        .minimize()
        .maximize()
        .separator()
        .close_window()
        .build()?;

    let help = SubmenuBuilder::new(app, w.help)
        .item(&item(app, "website", w.website, None)?)
        .item(&item(app, "support", w.support, None)?)
        .build()?;

    MenuBuilder::new(app).items(&[&app_menu, &file, &edit, &view, &playback, &window, &help]).build()
}

/// The page's zoom, kept here so Actual Size, Zoom In and Out step from where it is.
static ZOOM: std::sync::Mutex<f64> = std::sync::Mutex::new(1.0);

fn zoom(app: &AppHandle, change: Option<f64>) {
    let mut level = ZOOM.lock().unwrap_or_else(|e| e.into_inner());
    *level = match change { None => 1.0, Some(step) => (*level + step).clamp(0.5, 2.0) };
    if let Some(window) = app.get_webview_window("main") { let _ = window.set_zoom(*level); }
}

pub fn on_event(app: &AppHandle, id: &str) {
    match id {
        "check-updates" => crate::update::check(app.clone(), true),
        "zoom-reset" => zoom(app, None),
        "zoom-in" => zoom(app, Some(0.1)),
        "zoom-out" => zoom(app, Some(-0.1)),
        "website" => open(app, "https://cassett.app"),
        "support" => open(app, "mailto:support@cassett.app"),
        "lang-en" | "lang-fa" => {
            let locale = &id[5..];
            crate::update::set_locale(locale);
            // The page stores the choice and reloads in it; the menu follows here.
            let _ = app.emit("menu", format!("lang:{locale}"));
            if let Ok(menu) = build(app, locale) { let _ = app.set_menu(menu); }
        }
        "volume-up" | "volume-down" => { let _ = app.emit("menu", id); }
        other if PAGE_ACTIONS.contains(&other) => { let _ = app.emit("menu", other); }
        _ => {}
    }
}

fn open(app: &AppHandle, url: &str) {
    use tauri_plugin_opener::OpenerExt;
    let _ = app.opener().open_url(url, None::<&str>);
}

/// The menu in the language the page last chose (its cookie is not readable from here, so the
/// page tells us at start).
#[tauri::command]
pub fn menu_language(app: AppHandle, locale: String) -> Result<(), String> {
    crate::update::set_locale(&locale);
    *LOCALE.lock().unwrap_or_else(|e| e.into_inner()) = locale.clone();
    // Windows has no menu bar (the window draws its own top bar): the menu opens from its … button.
    if cfg!(target_os = "macos") {
        let menu = build(&app, &locale).map_err(|e| e.to_string())?;
        app.set_menu(menu).map_err(|e| e.to_string())?;
    }
    Ok(())
}

static LOCALE: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The whole menu as a popup under the … button of the Windows top bar, as Spotify has it.
#[tauri::command]
pub fn menu_popup(app: AppHandle, x: f64, y: f64) -> Result<(), String> {
    let locale = LOCALE.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let menu = build(&app, if locale.is_empty() { "en" } else { &locale }).map_err(|e| e.to_string())?;
    let window = app.get_webview_window("main").ok_or("no window")?;
    window.popup_menu_at(&menu, tauri::LogicalPosition::new(x, y)).map_err(|e| e.to_string())
}

/// A shortcut pressed in the page where there is no menu bar to catch it (Windows): same as the item.
#[tauri::command]
pub fn menu_action(app: AppHandle, id: String) { on_event(&app, &id); }
