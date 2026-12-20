//! `cassett-api://` — the app's route to the live API. It follows the redirect to
//! `host.cassett.app` and answers with the CORS headers the API itself does not send.

use std::sync::OnceLock;
use tauri::http::{header, HeaderValue, Request, Response, StatusCode};

const API_ORIGIN: &str = "https://cassett.app";
const APP_ORIGINS: [&str; 3] = ["tauri://localhost", "http://tauri.localhost", "http://localhost:1420"];
/// Everything else the page sends is the API's business; these describe the app's own origin.
/// `platform` is replaced, not forwarded: the shared web code labels this window a browser,
/// and the server names devices (and `lastPlatform`) from this header.
const DROP_HEADERS: [&str; 6] = ["host", "origin", "referer", "cookie", "x-cassett-token", "platform"];
const AUDIO_URL_HEADER: &str = "x-cassett-audio-url";
const RESPONSE_HEADERS: [&str; 5] = ["content-type", "content-length", "content-range", "accept-ranges", "cache-control"];

fn is_cassett_host(host: &str) -> bool {
    host == "cassett.app" || host.ends_with(".cassett.app")
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        // The API token must never follow a redirect off our own hosts.
        let redirects = reqwest::redirect::Policy::custom(|attempt| {
            let allowed = attempt.url().scheme() == "https" && attempt.url().host_str().is_some_and(is_cassett_host);
            if !allowed || attempt.previous().len() >= 5 { attempt.stop() } else { attempt.follow() }
        });
        reqwest::Client::builder().redirect(redirects).build().expect("http client")
    })
}

fn plain(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    let mut response = Response::new(message.as_bytes().to_vec());
    *response.status_mut() = status;
    response
}

async fn forward(request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let path = request.uri().path_and_query().map_or("/", |p| p.as_str()).to_owned();
    if !path.starts_with("/api/") {
        return plain(StatusCode::NOT_FOUND, "not an api path");
    }
    // Private Telegram uploads need the authenticated probe URL. Catalog audio
    // continues through the desktop media cache.
    let telegram_probe = request.method() == "HEAD"
        && request.uri().path().starts_with("/api/mp3/tg_");
    let method = request.method().clone();
    let mut outgoing = client().request(method, format!("{API_ORIGIN}{path}"));
    for (name, value) in request.headers() {
        if !DROP_HEADERS.contains(&name.as_str()) {
            outgoing = outgoing.header(name, value);
        }
    }
    outgoing = outgoing.header("platform", "desktop");
    if let Some(token) = request.headers().get("x-cassett-token").and_then(|t| t.to_str().ok()) {
        outgoing = outgoing.header(header::COOKIE, format!("token={token}"));
    }
    let incoming = match outgoing.body(request.into_body()).send().await {
        Ok(incoming) => incoming,
        Err(error) => { eprintln!("[proxy] {path}: {error:?}"); return plain(StatusCode::BAD_GATEWAY, &error.to_string()) }
    };
    let status = incoming.status();
    let headers = incoming.headers().clone();
    let body = match incoming.bytes().await {
        Ok(body) => body.to_vec(),
        Err(error) => return plain(StatusCode::BAD_GATEWAY, &error.to_string()),
    };
    let mut response = Response::new(body);
    *response.status_mut() = status;
    for name in RESPONSE_HEADERS.into_iter().chain(telegram_probe.then_some(AUDIO_URL_HEADER)) {
        if let Some(value) = headers.get(name) {
            response.headers_mut().insert(name, value.clone());
        }
    }
    response
}

/// A media element reading a song by ranges; anything else goes through `forward`.
async fn from_media_cache(request: &Request<Vec<u8>>) -> Option<Response<Vec<u8>>> {
    let path = request.uri().path_and_query()?.as_str();
    if request.method() != "GET" || !path.starts_with("/api/mp3/") {
        return None;
    }
    let range = request.headers().get(header::RANGE)?.to_str().ok()?.strip_prefix("bytes=")?;
    let (from, to) = range.split_once('-')?;
    let start: u64 = from.parse().ok()?;
    let end: Option<u64> = to.parse().ok();
    Some(match crate::media_cache::read(path, start, end).await {
        crate::media_cache::Answer::Failed(status) => plain(StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY), "audio unavailable"),
        crate::media_cache::Answer::Direct { start, end } => {
            let answer = client().get(format!("{API_ORIGIN}{path}")).header(header::RANGE, format!("bytes={start}-{end}")).send().await.ok()?;
            let (status, content_range) = (answer.status(), answer.headers().get(header::CONTENT_RANGE).cloned());
            let mut response = Response::new(answer.bytes().await.ok()?.to_vec());
            *response.status_mut() = status;
            let kind = answer_type(path, None);
            response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
            response.headers_mut().insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            if let Some(value) = content_range { response.headers_mut().insert(header::CONTENT_RANGE, value); }
            response
        }
        crate::media_cache::Answer::Bytes { body, start, total } => {
            let length = body.len() as u64;
            let kind = answer_type(path, (start == 0).then_some(&body[..]));
            let mut response = Response::new(body);
            *response.status_mut() = StatusCode::PARTIAL_CONTENT;
            let headers = response.headers_mut();
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
            headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
            headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
            if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{}/{total}", (start + length).saturating_sub(1))) {
                headers.insert(header::CONTENT_RANGE, value);
            }
            response
        }
    })
}

/// The decks ask the analysis route for a song; what this computer analysed answers first.
fn saved_analysis(app: &tauri::AppHandle, query: &str) -> Option<Response<Vec<u8>>> {
    let id = query.split('&').find_map(|pair| pair.strip_prefix("id="))?;
    let id = id.replace("%3A", ":").replace("%3a", ":");
    let data = crate::library::analysis_of(app, &id)?;
    let mut response = Response::new(serde_json::json!({ "tracks": { id: data } }).to_string().into_bytes());
    response.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("application/json"));
    Some(response)
}

/// A cover from disk, or from the server and then kept on disk.
async fn cached_image(app: &tauri::AppHandle, path: &str, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    if let Some((kind, body)) = crate::image_cache::read(app, path) {
        let mut response = Response::new(body);
        if let Ok(value) = HeaderValue::from_str(&kind) { response.headers_mut().insert(header::CONTENT_TYPE, value); }
        return response;
    }
    let response = forward(request).await;
    if response.status().is_success() {
        if let Some(kind) = response.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()) {
            crate::image_cache::write(app, path, kind, response.body());
        }
    }
    response
}

pub async fn handle(app: tauri::AppHandle, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let origin = request.headers().get(header::ORIGIN).cloned();
    if let Some(origin) = &origin {
        if !APP_ORIGINS.iter().any(|allowed| origin.as_bytes() == allowed.as_bytes()) {
            return plain(StatusCode::FORBIDDEN, "origin not allowed");
        }
    }
    let asked = request.headers().get(header::ACCESS_CONTROL_REQUEST_HEADERS).cloned();
    let mut response = if request.method() == "OPTIONS" {
        plain(StatusCode::NO_CONTENT, "")
    } else if let Some(saved) = (request.uri().path() == "/api/playback/analysis").then(|| saved_analysis(&app, request.uri().query().unwrap_or(""))).flatten() {
        saved
    } else if let Some(id) = request.uri().path().strip_prefix("/api/local-art/") {
        let id = id.replace("%3A", ":");
        let art = if id.starts_with("local:") { crate::library::local_art(&app, &id) } else { crate::downloads::local_art(&app, &id) };
        match art {
            Some((kind, data)) => {
                let mut response = Response::new(data);
                if let Ok(value) = HeaderValue::from_str(&kind) { response.headers_mut().insert(header::CONTENT_TYPE, value); }
                response
            }
            None => plain(StatusCode::NOT_FOUND, "no picture"),
        }
    } else if let Some(file) = (request.method() == "GET").then(|| crate::downloads::local_file(&app, request.uri().path())).flatten() {
        serve_file(&file, request.headers().get(header::RANGE).and_then(|r| r.to_str().ok()))
    } else if let Some(answer) = from_media_cache(&request).await {
        answer
    } else if let Some(path) = crate::image_cache::cacheable(request.method().as_str(), request.uri().path_and_query().map_or("", |p| p.as_str()))
        .then(|| request.uri().path().to_owned())
    {
        cached_image(&app, &path, request).await
    } else {
        let response = forward(request).await;
        with_local_analysis(&app, response)
    };
    let headers = response.headers_mut();
    headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.unwrap_or(HeaderValue::from_static("*")));
    headers.insert(header::ACCESS_CONTROL_ALLOW_METHODS, HeaderValue::from_static("GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS"));
    headers.insert(header::ACCESS_CONTROL_ALLOW_HEADERS, asked.unwrap_or(HeaderValue::from_static("authorization, content-type")));
    headers.insert(header::ACCESS_CONTROL_EXPOSE_HEADERS, HeaderValue::from_static("content-length, content-range, accept-ranges, x-cassett-audio-url"));
    response
}

/// Starts a download for the Rust decks, under the same redirect rule.
pub async fn start_download(path: &str) -> Result<reqwest::Response, String> {
    let response = client().get(format!("{API_ORIGIN}{path}")).send().await.map_err(|e| e.to_string())?;
    if response.status().is_success() { Ok(response) } else { Err(format!("audio {}", response.status())) }
}

/// As `start_download`, continuing from byte `from`. A server may ignore the range: check for 206.
pub async fn start_range_download(path: &str, from: u64) -> Result<reqwest::Response, String> {
    let mut request = client().get(format!("{API_ORIGIN}{path}"));
    if from > 0 {
        request = request.header(header::RANGE, format!("bytes={from}-"));
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    if response.status().is_success() { Ok(response) } else { Err(format!("audio {}", response.status())) }
}

/// A downloaded song, answered with the ranges the audio element asks for.
pub fn serve_file(file: &std::path::Path, range: Option<&str>) -> Response<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut opened) = std::fs::File::open(file) else { return plain(StatusCode::NOT_FOUND, "gone") };
    let Ok(size) = opened.metadata().map(|m| m.len()) else { return plain(StatusCode::NOT_FOUND, "gone") };
    let wanted = range.and_then(|r| r.strip_prefix("bytes=")).and_then(|r| r.split_once('-')).and_then(|(a, b)| {
        let start: u64 = a.parse().ok()?;
        let end = b.parse().unwrap_or(size.saturating_sub(1)).min(size.saturating_sub(1));
        (start <= end).then_some((start, end))
    });
    let (start, end) = wanted.unwrap_or((0, size.saturating_sub(1)));
    let mut body = vec![0; (end + 1 - start) as usize];
    if opened.seek(SeekFrom::Start(start)).is_err() || opened.read_exact(&mut body).is_err() {
        return plain(StatusCode::INTERNAL_SERVER_ERROR, "read failed");
    }
    let mut head = [0u8; 12];
    let kind = if opened.seek(SeekFrom::Start(0)).is_ok() && opened.read_exact(&mut head).is_ok() { audio_type(&head) } else { "audio/mpeg" };
    let mut response = Response::new(body);
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    headers.insert(header::CONTENT_LENGTH, HeaderValue::from(end + 1 - start));
    if wanted.is_some() {
        if let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}")) { headers.insert(header::CONTENT_RANGE, value); }
        *response.status_mut() = StatusCode::PARTIAL_CONTENT;
    }
    response
}

/// The audio format from a file's first bytes: Cassett has MP3 and, for newer songs, M4A (AAC).
pub fn audio_type(head: &[u8]) -> &'static str {
    match head {
        [_, _, _, _, b'f', b't', b'y', b'p', ..] => "audio/mp4",
        [b'f', b'L', b'a', b'C', ..] => "audio/flac",
        [b'R', b'I', b'F', b'F', ..] => "audio/wav",
        [b'O', b'g', b'g', b'S', ..] => "audio/ogg",
        _ => "audio/mpeg",
    }
}

/// A song's type, learnt from its first bytes when they pass by and remembered for later ranges.
fn answer_type(path: &str, head: Option<&[u8]>) -> &'static str {
    static SEEN: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, &'static str>>> = std::sync::OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(head) = head.filter(|h| h.len() >= 12) { seen.insert(path.to_string(), audio_type(head)); }
    seen.get(path).copied().unwrap_or("audio/mpeg")
}

/// Songs the catalog has no analysis for, but this computer analysed: their rows in any JSON the
/// API sends (Songs, playlists, search, the DJ library) get the local tempo, key and energy as their
/// `audioFeatures`, so the app's lists show them as they show Cassett's own.
fn with_local_analysis(app: &tauri::AppHandle, response: Response<Vec<u8>>) -> Response<Vec<u8>> {
    let json = response.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.contains("json"));
    if !json || !response.status().is_success() || response.body().len() > 8 << 20 { return response; }
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(response.body()) else { return response };
    fn rows<'a>(value: &'a serde_json::Value, out: &mut Vec<String>) {
        match value {
            serde_json::Value::Array(items) => items.iter().for_each(|v| rows(v, out)),
            serde_json::Value::Object(map) => {
                let song = map.contains_key("trackName") || map.contains_key("audioFeatures");
                if let (true, Some(id)) = (song, map.get("id").and_then(|v| v.as_str())) { out.push(id.to_string()); }
                map.values().for_each(|v| rows(v, out));
            }
            _ => {}
        }
    }
    let mut ids = Vec::new();
    rows(&value, &mut ids);
    if ids.is_empty() { return response; }
    let found = crate::library::local_features(app, &ids);
    if found.is_empty() { return response; }
    fn fill(value: &mut serde_json::Value, found: &std::collections::HashMap<String, serde_json::Value>) {
        match value {
            serde_json::Value::Array(items) => items.iter_mut().for_each(|v| fill(v, found)),
            serde_json::Value::Object(map) => {
                let id = map.get("id").and_then(|v| v.as_str()).map(str::to_owned);
                if let Some(features) = id.and_then(|id| found.get(&id)) {
                    // Cassett's own analysis wins where it has a tempo.
                    let has_own = map.get("audioFeatures").and_then(|f| f.get("bpm")).is_some_and(|b| b.as_f64().is_some_and(|b| b > 0.0));
                    if !has_own { map.insert("audioFeatures".into(), features.clone()); }
                }
                map.values_mut().for_each(|v| fill(v, found));
            }
            _ => {}
        }
    }
    fill(&mut value, &found);
    let Ok(body) = serde_json::to_vec(&value) else { return response };
    let (mut parts, _) = response.into_parts();
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, body)
}
