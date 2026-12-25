mod analysis;
pub mod background;
mod menu;
mod update;
pub mod key;
pub mod vocals;
mod api_proxy;
pub mod audio;
mod commands;
mod desk;
mod downloads;
mod library;
mod media_cache;
mod media_session;
mod midi;
mod models;
mod stems;
mod image_cache;
mod storage;

const BUFFER_FRAMES: u32 = 256;

const SELFTEST_SESSION: &str = r#"
window.__CASSETT_REAL_TOKEN__ = localStorage.getItem('cookie:token');
localStorage.setItem('cookie:token', 'selftest');
const realFetch = window.fetch.bind(window);
window.fetch = (input, init) => {
  const url = String(input instanceof Request ? input.url : input);
  const json = body => Promise.resolve(new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } }));
  if (url.includes('/user/validate') || url.includes('/token/validate')) return json({ user: [{ id: 'selftest', username: 'selftest', name: 'Self Test' }] });
  if (url.includes('/api/v3/library')) return json({});
  if (url.includes('onboarding')) return json({ completed: true });
  return realFetch(input, init);
};
"#;

#[tauri::command]
fn selftest_report(app: tauri::AppHandle, report: String) {
    println!("SELFTEST {report}");
    if std::env::var_os("CASSETT_SELFTEST").is_some() {
        app.exit(0);
    }
}

/// Payment pages, in the system browser. Only https, whatever the page asks for.
#[tauri::command]
fn open_in_browser(app: tauri::AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    if !url.starts_with("https://") {
        return Err("only https links open outside the app".into());
    }
    app.opener().open_url(url, None::<&str>).map_err(|e| e.to_string())
}

/// `~/Library/Logs/app.cassett.desktop/app.log`: failed calls and page errors, for reports.
#[tauri::command]
fn app_log(app: tauri::AppHandle, line: String) {
    use std::io::Write;
    use tauri::Manager;
    let Ok(dir) = app.path().app_log_dir() else { return };
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("app.log")) {
        let _ = writeln!(file, "{line}");
    }
    if std::env::var_os("CASSETT_SELFTEST").is_some() {
        println!("APPLOG {line}");
    }
}

#[tauri::command]
fn selftest_log(line: String) {
    println!("LOG {line}");
}

fn main_window_script() -> Option<String> {
    (cfg!(debug_assertions) && std::env::var_os("CASSETT_SELFTEST").is_some()).then(|| {
        let track = std::env::var("CASSETT_SELFTEST").unwrap_or_default();
        // "shell": a pretend session, so the signed-in screens can be checked with no account.
        let session = if track == "shell" { SELFTEST_SESSION } else { "" };
        let folder = std::env::var("CASSETT_SELFTEST_FOLDER").unwrap_or_default();
        // "script": a file with `async engine => …`, run on the DJ page; its answer is the report.
        let session = if track == "script" { format!("window.__CASSETT_SELFTEST_SCRIPT__ = {}", std::fs::read_to_string(&folder).unwrap_or_default()) } else { session.to_string() };
        format!("window.__CASSETT_SELFTEST__ = true; window.__CASSETT_SELFTEST_TRACK__ = {track:?}; window.__CASSETT_SELFTEST_FOLDER__ = {folder:?}; window.__CASSETT_SELFTEST_STEMS__ = {}; {session}", std::env::var_os("CASSETT_SELFTEST_STEMS").is_some())
    })
}

pub fn run() {
    let mut builder = tauri::Builder::default();
    if let Some(script) = main_window_script() {
        builder = builder.plugin(tauri::plugin::Builder::<tauri::Wry>::new("selftest").js_init_script(script).build());
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .manage(downloads::Downloads::default())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .menu(|app| if cfg!(target_os = "macos") { menu::build(app, "en") } else { tauri::menu::Menu::new(app) })
        .on_menu_event(|app, event| menu::on_event(app, event.id().as_ref()))
        .setup(|app| {
            background::init_pool();
            tauri::Manager::manage(app, library::Library::open(app.handle())?);
            downloads::start(app.handle());
            // A quiet look for a new version once the window is up; the self-test runs without one.
            if std::env::var_os("CASSETT_SELFTEST").is_none() {
                let handle = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                    update::check(handle, false);
                });
            }
            Ok(())
        })
        // Closing the window keeps the app, and its downloads, running; Cmd-Q quits.
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if cfg!(target_os = "macos") {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        // A page load replaces the console without telling it (its Back link, a reload): whatever
        // it had playing, and its reports, would otherwise carry on with nothing to control them.
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                use tauri::Manager;
                if let Some(audio) = webview.try_state::<commands::AudioState>() { commands::release(&audio); }
                if let Some(midi) = webview.try_state::<midi::MidiState>() { midi.release(); }
            }
        })
        .manage(midi::MidiState::default())
        .manage(commands::AudioState::new(audio::Engine::new(BUFFER_FRAMES)))
        .register_asynchronous_uri_scheme_protocol("cassett-api", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            tauri::async_runtime::spawn(async move { responder.respond(api_proxy::handle(app, request).await) });
        })
        .invoke_handler(tauri::generate_handler![
            commands::audio_send,
            commands::sound_decode,
            commands::sound_make,
            commands::sound_forget,
            commands::song_fetch,
            commands::song_cancel,
            commands::song_decode,
            commands::record_blocks,
            commands::record_file,
            commands::record_stop,
            commands::microphone_open,
            commands::microphone_close,
            commands::audio_devices,
            commands::audio_set_devices,
            commands::audio_subscribe,
            commands::audio_release,
            midi::midi_route,
            commands::audio_status,
            midi::midi_ports,
            midi::midi_listen,
            midi::midi_stop,
            midi::midi_send,
            analysis::analysis_queue,
            analysis::analysis_pause,
            library::stems_clear,
            library::playlists_list,
            library::playlist_create,
            library::playlist_rename,
            library::playlist_delete,
            library::playlist_tracks,
            library::playlist_add,
            library::playlist_remove,
            stems::stems_pause,
            stems::stems_cancel,
            stems::stems_use,
            storage::storage_usage,
            storage::storage_clear,
            storage::app_stats,
            library::library_folders,
            library::library_add_folder,
            library::library_rescan,
            library::library_remove_folder,
            library::library_tracks,
            library::library_known,
            library::library_drop,
            library::library_analysis,
            stems::stems_models,
            stems::stems_warm,
            stems::stems_export,
            stems::stems_separate,
            downloads::downloads_list,
            downloads::downloads_add,
            downloads::downloads_pause,
            downloads::downloads_resume,
            downloads::downloads_remove,
            downloads::downloads_export,
            downloads::notify,
            open_in_browser,
            app_log,
            selftest_report,
            media_session::media_session_update,
            selftest_log,
            menu::menu_language,
            menu::menu_popup,
            menu::menu_action,
            update::update_check,
            update::update_status,
        ])
        .build(tauri::generate_context!())
        .expect("build app")
        .run(|app, event| {
            // Clicking the Dock icon brings the hidden window back.
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                if let Some(window) = tauri::Manager::get_webview_window(app, "main") {
                    let _ = window.show();
                    let _ = window.set_focus();
                }
            }
            // An update downloaded but put off goes in as the app quits.
            if let tauri::RunEvent::Exit = event { update::install_pending_on_exit(); }
            #[cfg(not(target_os = "macos"))]
            let _ = (app, event);
        });
}
